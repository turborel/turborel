// Unit tests of the hello, its offer and the answer (RULES.md R-TEST-1).

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use turborel_replication::capabilities::{ASKED_CHANGES, HEARTBEATS};

use super::*;

/// The protocol's name the tests write.
const TBREPL: &[u8; NAME] = b"TBREPL\0\x01";
/// How long a maker waits for an answer in these tests.
const WAIT: Duration = Duration::from_millis(200);

/// A runtime of one thread, with its I/O and timers.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().unwrap()
}

/// What member 2 makes of a connection member 1 makes to it, member 1
/// offering `one` and member 2 `two`, and what member 1 makes of it, the
/// taker's first.
fn met(one: Offer, two: Offer) -> (Result<Capabilities, String>, Result<Capabilities, String>) {
    runtime().block_on(async {
        let (mut first_end, mut second_end) = tokio::io::duplex(1024);
        first_end.write_all(&hello(*TBREPL, ReplicaId(1))).await.unwrap();
        write_frame(&mut first_end, &one.frame()).await.unwrap();
        let mut bytes = [0_u8; LEN];
        second_end.read_exact(&mut bytes).await.unwrap();
        assert_eq!(read_hello(&bytes), (TBREPL.as_slice(), ReplicaId(1)));
        let (theirs, first) = offered(&mut second_end).await.unwrap();
        assert_eq!((theirs, first), (Some(one), None), "the offer read back");
        let took = answer(&mut second_end, two, (ReplicaId(1), theirs)).await;
        (took, answered(&mut first_end, one, (ReplicaId(2), WAIT)).await.map(|a| a.unwrap().0))
    })
}

/// An offer of `offers` in group `group`.
fn offer(offers: Capabilities, group: u64) -> Offer {
    Offer { offers, group, threads: None }
}

/// Verifies: [EXTENSION] RULES.md D1518. An offer carries the threads its
/// member states, read back as written. One cut short before them, as a
/// build before them writes, states none, and so does one stating 0. One
/// with bytes past them, as a later build may write, is still read, its
/// threads among it. A member answering an offer has its threads read by
/// the member that made the connection.
#[test]
fn an_offer_states_its_threads() {
    let four = Offer { threads: Some(4), ..offer(Capabilities::built(), ONE_GROUP) };
    let frame = four.frame();
    assert_eq!(Offer::read(&frame), Some(four), "read back");
    assert_eq!(Offer::read(&frame[..frame.len() - THREADS]), Some(Offer { threads: None, ..four }), "cut short before them");
    let zero = Offer { threads: Some(0), ..four }.frame();
    assert_eq!(Offer::read(&zero).map(|o| o.threads), Some(None), "0 states none");
    let mut longer = frame.clone();
    longer.extend_from_slice(&[7, 7, 7]);
    assert_eq!(Offer::read(&longer), Some(four), "bytes past them");
    let heard = runtime().block_on(async {
        let (mut first_end, mut second_end) = tokio::io::duplex(1024);
        let theirs = Some(offer(Capabilities::built(), ONE_GROUP));
        answer(&mut second_end, four, (ReplicaId(1), theirs)).await.unwrap();
        answered(&mut first_end, offer(Capabilities::built(), ONE_GROUP), (ReplicaId(2), WAIT)).await
    });
    assert_eq!(heard, Ok(Some((Capabilities::built(), Some(4)))), "the answer's threads");
}

/// Verifies: [DESIGN] RULES.md D1680. An offer is read back as written, a
/// bit this build does not know kept, as the set both have drops it. A
/// frame of another tag, or an offer cut short before its group, is no
/// offer.
#[test]
fn an_offer_is_read_back_as_written() {
    let later = offer(Capabilities::from_bits(Capabilities::built().bits() | (1 << 50)), 3);
    assert_eq!(Offer::read(&later.frame()), Some(later));
    assert_eq!(later.agreed(ReplicaId(1), offer(Capabilities::built(), 3)), Ok(Capabilities::built()));
    assert_eq!(Offer::read(&[1, 0, 0]), None, "a PREPARE");
    let cut = later.frame();
    assert_eq!(Offer::read(&cut[..cut.len() - THREADS - 1]), None, "cut short");
    assert_eq!(Offer::read(&[]), None, "a heartbeat");
}

/// Verifies: [DESIGN] RULES.md D1680, D1683. A member of a build that
/// lacks a capability is spoken to without it, whichever side made the
/// connection, both sides agreeing the set both have and neither dropping
/// it. Two of one build speak every capability.
#[test]
fn members_of_two_builds_agree_on_what_both_have() {
    let built = Capabilities::built();
    let older = built.without(ASKED_CHANGES);
    let newer_first = met(offer(built, ONE_GROUP), offer(older, ONE_GROUP));
    assert_eq!(newer_first, (Ok(older), Ok(older)), "the newer one makes it");
    let older_first = met(offer(older, ONE_GROUP), offer(built, ONE_GROUP));
    assert_eq!(older_first, (Ok(older), Ok(older)), "the older one makes it");
    let plain = met(offer(Capabilities::NONE, ONE_GROUP), offer(built, ONE_GROUP));
    assert_eq!(plain, (Ok(Capabilities::NONE), Ok(Capabilities::NONE)), "a member of none");
    assert_eq!(met(offer(built, 5), offer(built, 5)), (Ok(built), Ok(built)), "one build");
    assert!(!older.has(ASKED_CHANGES) && older.has(HEARTBEATS));
}

/// Verifies: [DESIGN] RULES.md D1683. A member of another group is refused
/// at both ends, each saying which groups met, whichever capabilities they
/// offer.
#[test]
fn a_member_of_another_group_is_refused_at_both_ends() {
    let built = Capabilities::built();
    let (at_two, at_one) = met(offer(built, ONE_GROUP), offer(built, 9));
    assert_eq!(at_two, Err("member 1 is of group 0, and this member of group 9".to_owned()));
    assert_eq!(at_one, Err("member 2 is of group 9, and this member of group 0".to_owned()));
}

/// Verifies: [DESIGN] RULES.md D1680, D1683. The exact bytes a member of a
/// build before offers writes, `TBREPL`, a zero byte, version 1 and its
/// number, then its frames, are read as a hello offering nothing. Its
/// first frame is left for the link, it is sent no answer, and it is taken
/// as a member of the one group, speaking nothing. A taker of another group
/// refuses it.
#[test]
fn a_hello_of_a_build_before_offers_speaks_nothing() {
    let prepare = [1_u8, 7, 0, 0, 0, 0, 0, 0, 0];
    let mut bytes = b"TBREPL\0\x01".to_vec();
    bytes.extend_from_slice(&2_u32.to_le_bytes());
    bytes.extend_from_slice(&u32::try_from(prepare.len()).unwrap().to_le_bytes());
    bytes.extend_from_slice(&prepare);
    let (head, mut rest) = bytes.split_at(LEN);
    assert_eq!(read_hello(head.try_into().unwrap()), (TBREPL.as_slice(), ReplicaId(2)));
    let (theirs, first) = runtime().block_on(offered(&mut rest)).unwrap();
    assert_eq!((theirs, first.as_deref()), (None, Some(prepare.as_slice())), "its first frame left for the link");
    let mut answered_with = Vec::new();
    let ours = offer(Capabilities::built(), ONE_GROUP);
    let spoken = runtime().block_on(answer(&mut answered_with, ours, (ReplicaId(2), theirs)));
    assert_eq!((spoken, answered_with.len()), (Ok(Capabilities::NONE), 0), "no answer written");
    let refused = runtime().block_on(answer(&mut Vec::new(), offer(Capabilities::built(), 3), (ReplicaId(2), None)));
    assert_eq!(refused, Err("member 2 is of group 0, and this member of group 3".to_owned()));
}

/// Verifies: [DESIGN] RULES.md D1680. A member that offers on a connection
/// that answers nothing within its wait, as a member of a build before
/// offers never does, has no set agreed, and nor has one answered by
/// another frame, as a heartbeat, so its transport tells the two kinds of
/// member apart. A connection that ends before an answer is given up.
#[test]
fn an_offer_unanswered_speaks_nothing() {
    let ours = offer(Capabilities::built(), ONE_GROUP);
    let (silent, closed, beaten) = runtime().block_on(async {
        let (mut quiet, _kept) = tokio::io::duplex(1024);
        let silent = answered(&mut quiet, ours, (ReplicaId(2), WAIT)).await;
        let (mut ended, gone) = tokio::io::duplex(1024);
        drop(gone);
        let closed = answered(&mut ended, ours, (ReplicaId(2), WAIT)).await;
        let (mut beating, mut beater) = tokio::io::duplex(1024);
        write_frame(&mut beater, &[]).await.unwrap();
        (silent, closed, answered(&mut beating, ours, (ReplicaId(2), WAIT)).await)
    });
    assert_eq!(silent, Ok(None));
    assert_eq!(beaten, Ok(None));
    assert!(closed.unwrap_err().starts_with("no answer to the offer"));
}
