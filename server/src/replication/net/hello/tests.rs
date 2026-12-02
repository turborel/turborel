// Unit tests of the hello and its answer (RULES.md R-TEST-1).

use turborel_replication::capabilities::{ASKED_CHANGES, HEARTBEATS};

use super::*;

/// The protocol's name the tests write.
const TBREPL: &[u8; NAME] = b"TBREPL\0\x01";

/// Member `from` of group `group`, offering `offers`.
fn member(from: u32, offers: Capabilities, group: u64) -> Hello {
    Hello { from: ReplicaId(from), offers, group }
}

/// What each side of a connection makes of the hello of `maker` taken by
/// `taker`, the taker's first.
fn met(maker: Hello, taker: Hello) -> (Result<Capabilities, String>, Result<Capabilities, String>) {
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    runtime.block_on(async {
        let (mut made, mut taken) = tokio::io::duplex(256);
        made.write_all(&maker.bytes(TBREPL)).await.unwrap();
        let mut bytes = [0_u8; LEN];
        taken.read_exact(&mut bytes).await.unwrap();
        let (name, theirs) = Hello::read(&bytes);
        assert_eq!((name, theirs), (TBREPL.as_slice(), maker), "the hello read back");
        let took = answer(&mut taken, taker, theirs).await;
        (took, answered(&mut made, maker, taker.from).await)
    })
}

/// Verifies: [DESIGN] RULES.md D1680. A hello is read back as written, its
/// name, member, capabilities and group, a bit this build does not know
/// kept, as the set both have drops it.
#[test]
fn a_hello_is_read_back_as_written() {
    let later = member(7, Capabilities::from_bits(Capabilities::built().bits() | (1 << 50)), 3);
    let bytes: [u8; LEN] = later.bytes(TBREPL).try_into().unwrap();
    assert_eq!(Hello::read(&bytes), (TBREPL.as_slice(), later));
    assert_eq!(later.agreed(member(1, Capabilities::built(), 3)), Ok(Capabilities::built()));
}

/// Verifies: [DESIGN] RULES.md D1680, D1683. A member of a build that
/// lacks a capability is spoken to without it, whichever side made the
/// connection, both sides agreeing the set both have and neither dropping
/// it. Two of one build speak every capability.
#[test]
fn members_of_two_builds_agree_on_what_both_have() {
    let built = Capabilities::built();
    let older = built.without(ASKED_CHANGES);
    let (newer_maker, older_taker) = met(member(1, built, ONE_GROUP), member(2, older, ONE_GROUP));
    assert_eq!((newer_maker, older_taker), (Ok(older), Ok(older)), "the newer one makes it");
    let (older_maker, newer_taker) = met(member(2, older, ONE_GROUP), member(1, built, ONE_GROUP));
    assert_eq!((older_maker, newer_taker), (Ok(older), Ok(older)), "the older one makes it");
    let plain = met(member(2, Capabilities::NONE, ONE_GROUP), member(1, built, ONE_GROUP));
    assert_eq!(plain, (Ok(Capabilities::NONE), Ok(Capabilities::NONE)), "a member of none");
    assert_eq!(met(member(1, built, 5), member(2, built, 5)), (Ok(built), Ok(built)), "one build");
    assert!(!older.has(ASKED_CHANGES) && older.has(HEARTBEATS));
}

/// Verifies: [DESIGN] RULES.md D1683. A member of another group is refused
/// at both ends, each saying which groups met, whichever capabilities they
/// offer.
#[test]
fn a_member_of_another_group_is_refused_at_both_ends() {
    let built = Capabilities::built();
    let (taker, maker) = met(member(1, built, ONE_GROUP), member(2, built, 9));
    assert_eq!(taker, Err("member 1 is of group 0, and this member of group 9".to_owned()));
    assert_eq!(maker, Err("member 2 is of group 9, and this member of group 0".to_owned()));
}

/// Verifies: [DESIGN] RULES.md D1680. A connection that closes before its
/// answer is given up, saying no answer came.
#[test]
fn a_hello_unanswered_is_given_up() {
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let why = runtime.block_on(async {
        let (mut made, taken) = tokio::io::duplex(64);
        drop(taken);
        answered(&mut made, member(1, Capabilities::built(), ONE_GROUP), ReplicaId(2)).await.unwrap_err()
    });
    assert!(why.starts_with("no answer to the hello"), "{why}");
}
