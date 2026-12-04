// Unit tests of the inbox's bound and count (RULES.md R-TEST-1, D3305).

use super::*;
use crate::capabilities::tags;

/// A frame of `tag`, `len` bytes long.
fn frame(tag: u8, len: usize) -> Vec<u8> {
    let mut out = vec![0_u8; len];
    out[0] = tag;
    out
}

/// The tags and senders waiting, oldest first, taken.
fn waiting(inbox: &Inbox) -> Vec<(u32, u8, usize)> {
    inbox.take().into_iter().map(|(from, f)| (from.0, f[0], f.len())).collect()
}

/// An inbox counted in a budget of `limit` bytes, its bound an
/// `INBOX_PART` of it.
fn counted(limit: usize) -> (Inbox, Arc<MemoryBudget>) {
    let budget = MemoryBudget::new(limit);
    let inbox = Inbox::default();
    inbox.count_in(Arc::clone(&budget)).unwrap();
    (inbox, budget)
}

/// The bytes the budget lists as the inbox's.
fn listed(budget: &MemoryBudget) -> usize {
    budget.reservations().into_iter().find(|(what, _)| what == INBOX_RESERVATION).map(|(_, bytes)| bytes).unwrap()
}

/// Verifies: [DESIGN] RULES.md D3305. Under its bound an inbox keeps every
/// frame in the order it arrived, two COMMITs of one member among them.
/// Its bytes are counted in the budget as `INBOX_RESERVATION`, and given
/// back as they are taken.
#[test]
fn under_its_bound_an_inbox_keeps_every_frame_and_counts_it() {
    let (inbox, budget) = counted(INBOX_PART.saturating_mul(1000));
    inbox.push(ReplicaId(2), frame(tags::COMMIT, 30));
    inbox.push(ReplicaId(2), frame(tags::PREPARE, 40));
    inbox.push(ReplicaId(2), frame(tags::COMMIT, 30));
    assert_eq!(inbox.bytes(), 100);
    assert_eq!(listed(&budget), 100);
    assert_eq!(budget.reserved(), 100);
    assert_eq!(waiting(&inbox), [(2, tags::COMMIT, 30), (2, tags::PREPARE, 40), (2, tags::COMMIT, 30)]);
    assert_eq!(listed(&budget), 0, "given back as taken");
    inbox.push(ReplicaId(3), frame(tags::ROOM, 9));
    inbox.clear();
    assert_eq!((inbox.bytes(), budget.reserved()), (0, 0), "given back as cleared");
}

/// Verifies: [DESIGN] RULES.md D3305, D3303. Past its bound, a frame of a
/// tag a newer one makes useless removes the older of its tag from the
/// same member, and is put at the end, after a PREPARE that came between.
/// One of the same tag from another member stays. A PREPARE past the
/// bound is kept all the same. Regression test (R-TEST-7). The inbox had
/// no bound, and held every DOVIEWCHANGE resent.
#[test]
fn past_its_bound_a_newer_frame_replaces_the_older_of_its_kind() {
    let (inbox, budget) = counted(INBOX_PART.saturating_mul(100));
    inbox.push(ReplicaId(2), frame(tags::DO_VIEW_CHANGE, 60));
    inbox.push(ReplicaId(3), frame(tags::DO_VIEW_CHANGE, 20));
    inbox.push(ReplicaId(2), frame(tags::PREPARE, 10));
    inbox.push(ReplicaId(2), frame(tags::DO_VIEW_CHANGE, 70));
    assert_eq!(inbox.bytes(), 100, "the older of member 2 removed");
    inbox.push(ReplicaId(2), frame(tags::PREPARE, 50));
    assert_eq!(inbox.bytes(), 150, "a PREPARE is kept past the bound");
    assert_eq!(listed(&budget), 150);
    let kept = [(3, tags::DO_VIEW_CHANGE, 20), (2, tags::PREPARE, 10), (2, tags::DO_VIEW_CHANGE, 70), (2, tags::PREPARE, 50)];
    assert_eq!(waiting(&inbox), kept);
}

/// Verifies: [DESIGN] RULES.md D3305. An inbox not yet counted is bounded
/// by its share of the default budget, and counted from the bytes it holds
/// once it is.
#[test]
fn an_inbox_counted_late_counts_what_it_holds() {
    let inbox = Inbox::default();
    let most = DEFAULT_BUDGET.checked_div(INBOX_PART).unwrap();
    inbox.push(ReplicaId(2), frame(tags::COMMIT, 8));
    assert_eq!(inbox.locked().bound(), most);
    let budget = MemoryBudget::new(DEFAULT_BUDGET);
    inbox.count_in(Arc::clone(&budget)).unwrap();
    assert_eq!(listed(&budget), 8);
}
