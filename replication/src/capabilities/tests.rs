// Unit tests of the registry of the links' capabilities and tags
// (RULES.md R-TEST-1).

use std::collections::BTreeSet;

use super::*;

/// Verifies: [DESIGN] RULES.md D1680, D3102, D3788. Every tag of the group's link is
/// named once, every kind of a part's link, of a service link and of a range link once, a
/// range link carrying each of its kinds and its heartbeat whatever it speaks, and every capability
/// takes a bit of its own below 64. Each capability a tag needs is one
/// this build has, so it offers what its own frames need.
#[test]
fn every_tag_and_capability_is_taken_once() {
    let link: BTreeSet<u8> = LINK_TAGS.iter().map(|t| t.tag).collect();
    assert_eq!(link.len(), LINK_TAGS.len(), "a tag of the group's link taken twice");
    let parts: BTreeSet<u8> = PART_KINDS.iter().map(|t| t.tag).collect();
    assert_eq!(parts.len(), PART_KINDS.len(), "a kind of a part's link taken twice");
    let spans: BTreeSet<u8> = SPAN_KINDS.iter().map(|t| t.tag).collect();
    assert_eq!(spans.len(), SPAN_KINDS.len(), "a kind of a range link taken twice");
    assert!(SPAN_KINDS.iter().all(|t| t.needs.is_none()));
    assert!(SPAN_KINDS.iter().all(|k| Capabilities::NONE.carries_span(&[k.tag])) && Capabilities::NONE.carries_span(&[]));
    let service: BTreeSet<u8> = SERVICE_KINDS.iter().map(|t| t.tag).collect();
    assert_eq!(service.len(), SERVICE_KINDS.len(), "a kind of a service link taken twice");
    assert!(SERVICE_KINDS.iter().all(|t| t.needs.is_none()));
    let bits: BTreeSet<u8> = KNOWN.iter().map(|c| c.bit).collect();
    assert_eq!(bits.len(), KNOWN.len(), "a capability's bit taken twice");
    assert!(KNOWN.iter().all(|c| c.bit < 64));
    let names: BTreeSet<&str> = KNOWN.iter().map(|c| c.name).collect();
    assert_eq!(names.len(), KNOWN.len());
    for tag in LINK_TAGS.iter().chain(PART_KINDS.iter()) {
        assert!(tag.needs.is_none_or(|c| Capabilities::built().has(c)), "{} needs a capability not built", tag.name);
    }
}

/// Verifies: [DESIGN] RULES.md D1680, D2913, D3805. Tags 13 and 14 need
/// asked view changes, the wholes ask needs whole runs, the owner
/// recovery's ask needs owner recoveries, the ask of a checkpoint needs
/// asked checkpoints, and every other tag of the consensus and the driver
/// needs none.
#[test]
fn tags_13_and_14_need_asked_view_changes() {
    assert_eq!(needed(&LINK_TAGS, &[tags::ASK_CHANGE]), Some(ASKED_CHANGES));
    assert_eq!(needed(&LINK_TAGS, &[tags::CHANGE_ANSWER, 0, 0]), Some(ASKED_CHANGES));
    assert_eq!(needed(&LINK_TAGS, &[tags::WHOLE_WANTED]), Some(WHOLE_RUNS));
    assert_eq!(needed(&LINK_TAGS, &[tags::OWNER_RECOVERY]), Some(OWNER_RECOVERIES));
    assert_eq!(needed(&LINK_TAGS, &[tags::CHECKPOINT_WANTED]), Some(ASKED_CHECKPOINTS));
    assert_eq!(needed(&LINK_TAGS, &[]), Some(HEARTBEATS), "an empty frame is a heartbeat");
    let base = [tags::PREPARE, tags::EPOCH_STARTED, tags::REQUEST, tags::ANSWER, tags::ROOM, tags::OFFER];
    assert!(base.iter().all(|&tag| needed(&LINK_TAGS, &[tag]).is_none()));
    assert_eq!(LINK_TAGS.iter().filter(|t| t.needs.is_some()).count(), 5);
}

/// Verifies: [DESIGN] RULES.md D1680. The set both members have is what
/// each offers in common. A bit this build does not know, offered by a
/// later build, is dropped against this build's set, and a set of none
/// keeps none.
#[test]
fn the_set_both_have_is_what_each_offers() {
    let built = Capabilities::built();
    assert_eq!(
        built.names(),
        ["asked view changes", "heartbeats", "whole runs", "offers", "owner recoveries", "fragments", "asked checkpoints"]
    );
    let older = built.without(ASKED_CHANGES);
    assert_eq!(built.both(older), older);
    assert_eq!(older.both(built), older, "the same both ways");
    assert!(!built.both(older).has(ASKED_CHANGES) && built.both(older).has(HEARTBEATS));
    let later = Capabilities::from_bits(built.bits() | (1 << 40));
    assert_eq!(later.both(built), built, "a bit unknown here is dropped");
    assert_eq!(Capabilities::NONE.both(built), Capabilities::NONE);
    assert_eq!(Capabilities::from_bits(built.bits()).bits(), built.bits());
    let far = Capability { bit: 64, name: "past the set" };
    assert!(!Capabilities::from_bits(u64::MAX).with(far).has(far), "a bit past 63 is never had");
}

/// Verifies: [DESIGN] RULES.md D1681. A link carries a frame that needs a
/// capability only if it speaks it, and every frame that needs none
/// whatever it speaks. A frame of a tag no entry names, as a plug-in
/// consensus's, needs none. A part's message needs none yet.
#[test]
fn a_link_carries_a_gated_frame_only_if_it_speaks_its_capability() {
    let none = Capabilities::NONE;
    let built = Capabilities::built();
    assert!(none.carries(&[tags::PREPARE, 1, 2]) && none.carries(&[tags::ROOM]));
    assert!(!none.carries(&[tags::ASK_CHANGE]) && !none.carries(&[tags::CHANGE_ANSWER]));
    assert!(!none.carries(&[]) && !none.carries(&[tags::WHOLE_WANTED]));
    assert!(built.carries(&[tags::ASK_CHANGE]) && built.carries(&[]) && built.carries(&[tags::WHOLE_WANTED]));
    let heartbeats = none.with(HEARTBEATS);
    assert!(heartbeats.carries(&[]) && !heartbeats.carries(&[tags::ASK_CHANGE]));
    assert!(none.carries(&[200]), "a tag of no entry");
    assert!(PART_KINDS.iter().all(|k| none.carries_part(&[k.tag])));
    assert!(none.carries_part(&[]), "a part's heartbeat is as old as the link");
}

/// Verifies: [DESIGN] RULES.md D1681. A part's link withholds a message
/// whose kind needs a capability it does not speak, as a later kind would,
/// carries one it speaks, and carries every heartbeat.
#[test]
fn a_parts_link_carries_a_gated_kind_only_if_it_speaks_it() {
    let table = [base(1, "OPEN"), gated(9, "LATER", WHOLE_RUNS)];
    assert!(!Capabilities::NONE.carries_of(&table, &[9, 0]));
    assert!(Capabilities::NONE.with(WHOLE_RUNS).carries_of(&table, &[9, 0]));
    assert!(Capabilities::NONE.carries_of(&table, &[1]));
    assert!(Capabilities::NONE.carries_part(&[]) && !Capabilities::NONE.carries(&[]));
}

/// Verifies: [DESIGN] RULES.md D3303. A frame of a tag a newer one makes
/// useless is replaceable by its tag, every tag so named being one of the
/// group's link. PREPARE and PREPAREOK never are, nor the asks of whole
/// runs, owner recoveries and checkpoints, nor a heartbeat, nor a tag of
/// no entry.
#[test]
fn only_frames_a_newer_one_makes_useless_are_replaceable() {
    for &tag in &REPLACEABLE {
        assert!(LINK_TAGS.iter().any(|t| t.tag == tag), "{tag} is a tag of the group's link");
        assert_eq!(replaceable(&[tag, 1, 2]), Some(tag));
    }
    let view_change = [tags::START_VIEW_CHANGE, tags::DO_VIEW_CHANGE, tags::START_VIEW, tags::COMMIT, tags::NEW_STATE];
    assert!(view_change.iter().all(|tag| REPLACEABLE.contains(tag)));
    let kept = [tags::PREPARE, tags::PREPARE_OK, tags::WHOLE_WANTED, tags::OWNER_RECOVERY, tags::CHECKPOINT_WANTED, tags::OFFER, 200];
    assert!(kept.iter().all(|&tag| replaceable(&[tag]).is_none()), "never replaced");
    assert_eq!(replaceable(&[]), None, "a heartbeat");
    let set: BTreeSet<u8> = REPLACEABLE.iter().copied().collect();
    assert_eq!(set.len(), REPLACEABLE.len(), "each once");
}
