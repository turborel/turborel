//! Unit tests of a B-link index's cuts (RULES.md D297, D1508, D1570): its
//! morsels hold what its search finds, and a copy filled in another order,
//! whose tree splits otherwise, cut where it was cut holds the same
//! entries morsel by morsel. A range's lower bound has room for an
//! entry's key (RULES.md D2908).

use super::*;
use crate::index::Index;
use crate::index::cut_check::{alike, covering};

/// An index of 20,000 entries of 500 keys, filled in `order`.
fn filled(order: impl Iterator<Item = u64>) -> Arc<dyn Index> {
    let made = index(&[MONEY]);
    for row in order {
        made.insert(Key(vec![exact(i128::from(row % 500), 0)]), row).unwrap();
    }
    made
}

/// Verifies: [DESIGN] RULES.md D297, D1508, D1570. Every entry, and a range,
/// cut into up to 8 morsels, are what the search finds, each entry once.
/// The index filled backward, its leaves split at other keys, cut where the
/// first was cut gives each morsel the same entries, and the morsels hold
/// entries in more than one.
#[test]
fn a_copy_filled_otherwise_cuts_into_the_same_morsels() {
    let (forward, backward) = (filled(0..20_000), filled((0..20_000).rev()));
    for probe in [Probe::All, Probe::Compare { op: CompOp::Ge, value: exact(120, 0) }] {
        assert!(alike(&forward, &backward, &probe, 8) > 1, "{probe:?} cut into several morsels");
    }
    let (cuts, parts) = covering(&forward, &Probe::Compare { op: CompOp::Gt, value: exact(600, 0) }, 8);
    assert!(parts.iter().all(Vec::is_empty), "a range of no entry, cut at {cuts:?}, holds none in any morsel");
}

/// Verifies: [DESIGN] RULES.md D1570. A populated B-link index cuts a
/// probe of each kind exactly when its method says before the read that it
/// does, every kind but a function's call and an XML query.
#[test]
fn a_b_link_index_cuts_each_kind_of_probe_as_its_method_says() {
    let probes = crate::index::cut_check::every_kind(&exact(120, 0), vec![crate::index::cut_check::any_call()]);
    let cut = crate::index::cut_check::agrees(&filled(0..4_000), BTREE_METHOD, &probes);
    assert_eq!(cut, probes.len() - 3, "all but the call and the two XML queries");
}

/// Verifies: [DESIGN] RULES.md D2908. The lower bound of an equality
/// probe's range, of a prefix's, and of a prefix's then a comparison has
/// room for an entry's row id after its key, so a search that bounds its
/// scan past the entries it took writes their key there and grows nothing.
#[test]
fn a_ranges_lower_bound_has_room_for_an_entrys_key() {
    let made = index(&[MONEY, MONEY]);
    let probes = [
        Probe::Compare { op: CompOp::Eq, value: exact(1_000, 2) },
        Probe::Prefix { equal: vec![exact(1_000, 2)], then: None },
        Probe::Prefix { equal: vec![exact(1_000, 2)], then: Some((CompOp::Ge, exact(5, 2))) },
    ];
    for probe in &probes {
        let range = made.range(probe).unwrap();
        let room = match &range.lower {
            Bound::Included(lower) => lower.capacity().saturating_sub(lower.len()),
            Bound::Excluded(_) | Bound::Unbounded => 0,
        };
        assert!(room >= ROW_ID, "{probe:?} leaves {room} bytes");
    }
}
