//! Unit tests of a partition's groups adopted where they lie (RULES.md
//! D1300): a wide partition holds the groups a table merges of the same
//! morsels, each with the same first row and states, in the same order,
//! whenever it went wide, through a freeze between Mades, and of keys
//! that collide, and lines asked for ahead of its probes (D3901).

use std::cell::Cell;
use std::sync::Arc;

use super::super::super::{Key, hash_values};
use super::super::{FINE, fine_bits};
use super::*;
use crate::functions::Registry;
use crate::kernels::Kernels;
use crate::logical::Expr;
use crate::value::{DataType, Decimal, Spelled, Value};

/// The type of an INTEGER column.
const INTEGER: DataType = DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Integer };

/// The seed every table of these tests hashes by, asking `Counted` for
/// lines ahead.
fn seed() -> Seed {
    Seed::fixed(0x5EED).asking(Arc::new(Counted))
}

thread_local! {
    /// The lines this thread's tables asked for.
    static ASKED: Cell<usize> = const { Cell::new(0) };
}

/// Kernels that count the lines a table asks for, and fetch none.
struct Counted;

impl Kernels for Counted {
    fn name(&self) -> &'static str {
        "COUNTED"
    }

    fn prefetch(&self, lines: &[*const u8]) {
        assert!(lines.iter().all(|line| !line.is_null()), "a line asked for is of memory held");
        ASKED.with(|asked| asked.set(asked.get().saturating_add(lines.len())));
    }
}

/// A call of the built-in set function `name` of a column of type `of`,
/// or of rows (COUNT(*)) if none.
fn call(name: &str, of: Option<DataType>) -> AggCall {
    let func = Registry::with_set_functions().aggregate(name).unwrap();
    let result = func.0.result_type(of.clone()).unwrap();
    AggCall { func, arg: of.map(|_| Expr::Column(0)), distinct: false, result, filter: None, distribution: None, label: name.to_owned() }
}

/// COUNT(*), SUM, MIN, MAX and AVG of an INTEGER column, and ANY_VALUE
/// of one, which keeps the value of the first row it is given, so what
/// it holds of a group tells the order the group's rows were merged in.
fn calls() -> Vec<AggCall> {
    let of = |name: &str| call(name, Some(INTEGER));
    vec![call("COUNT", None), of("SUM"), of("MIN"), of("MAX"), of("AVG"), of("ANY_VALUE")]
}

/// The key of the number `n`: an integer, and beside it a text if `text`.
fn key(n: i128, text: bool) -> Vec<Value> {
    let number = Value::Exact(Decimal::new(n, 0));
    if text { vec![number, Value::Char(format!("k{n} ").into())] } else { vec![number] }
}

/// A morsel's table of one row a number of `numbers`, the `r`th row
/// numbered `first + r`, keyed by its number, its integer the number and
/// the value ANY_VALUE is given the row's own number.
fn morsel(numbers: &[i128], first: u64, text: bool) -> GroupTable {
    let aggs = calls();
    let mut table = GroupTable::with_room(key(0, text).len(), &aggs, &seed(), 0);
    for (r, &n) in (first..).zip(numbers) {
        let states: Vec<Vec<u8>> = aggs
            .iter()
            .enumerate()
            .map(|(at, agg)| {
                let mut acc = agg.func.0.accumulator(agg.result.clone());
                let value = match at {
                    0 => Value::Null,
                    1..=4 => Value::Exact(Decimal::new(n, 0)),
                    _ => Value::Exact(Decimal::new(i128::from(r), 0)),
                };
                acc.update(&value).unwrap();
                let mut state = Vec::new();
                assert!(acc.write_state(&mut state));
                state
            })
            .collect();
        let values = key(n, text);
        let g = table.found_or_made(hash_values(table.seed(), &values), Key::Values(&values), r);
        table.merge_written(g, (r, &states)).unwrap();
    }
    table
}

/// The groups of `table`, each its first row's number and its row, in
/// the order the table holds them.
fn groups(table: &GroupTable) -> Vec<String> {
    table.finished().unwrap().iter().map(|group| format!("{group:?}")).collect()
}

/// Four morsels' groups split among `parts` partitions: keys that come
/// once, keys a later morsel holds again, and keys a morsel holds twice.
fn mades(text: bool, parts: usize) -> Vec<Arc<Made>> {
    mades_by(text, parts, 0)
}

/// As `mades`, each partition's groups by the sub-parts up to `fine` bits
/// below it name (RULES.md D1405).
fn mades_by(text: bool, parts: usize, fine: u32) -> Vec<Arc<Made>> {
    let morsels: [Vec<i128>; 4] = [
        (0..900).collect(),
        (600..1500).rev().collect(),
        (0..300).chain(0..300).chain(1400..1700).collect(),
        (850..950).chain(2000..2400).collect(),
    ];
    let numbered = (0_u64..).step_by(10_000).zip(&morsels);
    numbered.map(|(first, numbers)| Arc::new(morsel(numbers, first, text).made_by(parts, &[], fine).unwrap())).collect()
}

/// The runs of partition `part` of `handed`, a wave's.
fn runs(handed: &[Arc<Made>], part: usize) -> Vec<Run<'_>> {
    handed.iter().map(|made| (made, made.part_places(part))).collect()
}

/// Partition `part` of `handed` merged: the first `as_table` Mades into
/// a table, which then goes wide, the others into the wide partition as
/// one wave, or as two, the partition frozen and taken up again before
/// the last Made, if `thaw`, its sub-parts of `sub` groups and rows or
/// so; gathered.
fn gathered(handed: &[Arc<Made>], part: usize, (as_table, thaw, sub): (usize, bool, usize)) -> GroupTable {
    let width = handed[0].keys.width();
    let mut first = GroupTable::new(width, &calls(), &seed(), usize::MAX);
    for made in handed.iter().take(as_table) {
        first.absorb(made, part).unwrap();
    }
    let mut wide = Wide::of(first);
    let rest = &handed[as_table..];
    let (wave, last) = rest.split_at(if thaw { rest.len().saturating_sub(1) } else { rest.len() });
    wide.absorb_wave(&runs(wave, part), sub).unwrap();
    if thaw {
        wide = Wide::thawed(wide.frozen().unwrap(), &calls(), &seed()).unwrap();
        wide.absorb_wave(&runs(last, part), sub).unwrap();
    }
    wide.into_table().unwrap()
}

/// Verifies: [DESIGN] (RULES.md D1300, D1301) A partition that goes wide before
/// its first Made, after its first or after its second, and is frozen and taken
/// up again between two waves or not, its groups in one sub-part or in sub-parts
/// of eight or so, gathers into a table that holds what a table merged of the
/// same Mades holds: every group once, in the order of the first rows, with that
/// first row's number, its count, sum, extremes and mean, and the value of its
/// first row, which a merge in any other order would not give, though some
/// groups took one row and stayed where they lay, some took rows of several
/// Mades and some two rows of one. Of keys of integers and of texts beside them.
#[test]
fn a_wide_partition_holds_the_groups_a_table_holds_in_its_order() {
    for (text, parts) in [(false, 4_usize), (true, 4), (false, 1)] {
        let handed = mades(text, parts);
        for part in 0..parts {
            let mut table = GroupTable::new(key(0, text).len(), &calls(), &seed(), usize::MAX);
            for made in &handed {
                table.absorb(made, part).unwrap();
            }
            let expected = groups(&table);
            assert!(expected.len().saturating_mul(parts) > 400, "the keys spread");
            let ways = [(0_usize, false), (1, false), (2, true), (0, true)];
            for how in ways.iter().flat_map(|&(as_table, thaw)| [(as_table, thaw, 8_usize), (as_table, thaw, usize::MAX)]) {
                let wide = gathered(&handed, part, how);
                assert_eq!(groups(&wide), expected, "text keys {text}, part {part} of {parts}, wide after and thawed {how:?}");
                assert!(wide.in_order());
            }
        }
    }
}

/// Verifies: [DESIGN] (RULES.md D1300, D1301) A wave merged into a wide
/// partition tells how many of its rows were new groups, the partition lists its
/// groups in more sub-parts as waves bring more, each split among those the
/// further bits name with its groups of several rows, and what it gathers into
/// is still the table merged of the same Mades. A wide partition between waves
/// counts its share of the Mades it adopted among the bytes it holds, more the
/// more it adopted.
#[test]
fn a_wide_partition_counts_its_new_groups_and_the_bytes_it_adopted() {
    let handed = mades(false, 1);
    let mut wide = Wide::of(GroupTable::new(1, &calls(), &seed(), usize::MAX));
    let mut table = GroupTable::new(1, &calls(), &seed(), usize::MAX);
    let (mut new, mut sub_parts) = (Vec::new(), Vec::new());
    for made in &handed {
        new.push(wide.absorb_wave(&runs(std::slice::from_ref(made), 0), 8).unwrap());
        sub_parts.push(wide.sub_parts());
        table.absorb(made, 0).unwrap();
    }
    assert_eq!(new, [900, 600, 200, 400], "the keys no Made before held");
    assert_eq!(sub_parts, [128, 256, 512, 512], "sub-parts of eight for the groups listed and the rows handed");
    let all = wide.frozen().unwrap().bytes();
    let mut again = Wide::of(GroupTable::new(1, &calls(), &seed(), usize::MAX));
    for made in &handed {
        again.absorb_wave(&runs(std::slice::from_ref(made), 0), 8).unwrap();
    }
    assert_eq!(groups(&again.into_table().unwrap()), groups(&table), "split between waves");
    let mut one = Wide::of(GroupTable::new(1, &calls(), &seed(), usize::MAX));
    one.absorb_wave(&runs(&handed[..1], 0), 8).unwrap();
    let least = one.frozen().unwrap().bytes();
    assert!(least >= handed[0].bytes(), "a Made adopted whole is held whole: {least}");
    assert!(all > least, "{all} bytes of four Mades, {least} of one");
}

/// Verifies: [DESIGN] (RULES.md D1300, D357) A wide partition whose groups'
/// hashes collide past the longest probe places them by keyed hashes, each key
/// read where its group lies, and still lists every key once, the keys merged
/// again all found.
#[test]
fn colliding_groups_turn_a_wide_partition_keyed() {
    let aggs = calls();
    let mut colliding = GroupTable::new(1, &aggs, &seed(), usize::MAX);
    for n in 0_u64..400 {
        colliding.make(42, Key::Values(&key(i128::from(n), false)), n);
    }
    let made = Arc::new(colliding.frozen().unwrap());
    let places: Vec<u32> = (0..400).collect();
    let mut wide = Wide::of(GroupTable::new(1, &aggs, &seed(), usize::MAX));
    assert_eq!(wide.absorb_wave(&[(&made, &places)], 8).unwrap(), 400);
    assert!(wide.is_keyed());
    assert_eq!(wide.absorb_wave(&[(&made, &places)], 8).unwrap(), 0);
    assert_eq!(wide.len(), 400);
    let mut table = GroupTable::new(1, &aggs, &seed(), usize::MAX);
    table.absorb_whole(&made).unwrap();
    table.absorb_whole(&made).unwrap();
    assert_eq!(groups(&wide.into_table().unwrap()), groups(&table));
}

/// Verifies: [DESIGN] (RULES.md D1339) A wide partition gives a Made every entry
/// of which it was handed still lies in it to be read by the Made's own run of
/// the partition, the same places at the same address, and lists the places of
/// the groups that lie in a Made some of whose entries a later entry met, as
/// many as still lie there.
#[test]
fn a_made_whose_entries_all_lie_in_it_is_read_by_its_own_run() {
    let mut handed = mades(false, 1);
    let fresh: Vec<i128> = (5000..5300).collect();
    handed.push(Arc::new(morsel(&fresh, 50_000, false).made(1, &[]).unwrap()));
    let mut wide = Wide::of(GroupTable::new(1, &calls(), &seed(), usize::MAX));
    wide.absorb_wave(&runs(&handed, 0), 8).unwrap();
    let lying = wide.lying();
    let counts: Vec<usize> = lying.iter().map(|run| run.places().len()).collect();
    assert_eq!(counts, [300, 450, 200, 400, 300], "the groups no later entry met");
    let own: Vec<bool> = lying.iter().zip(&handed).map(|(run, made)| std::ptr::eq(run.places(), made.part_places(0))).collect();
    assert_eq!(own, [false, false, false, false, true], "the last Made alone is read by its own run");
}

/// Verifies: [DESIGN] (RULES.md D1405) Mades that put each partition's
/// groups by the sub-parts eight bits below it name hold a partition's
/// groups of one sub-part together and in the order the morsel made
/// them, and the same groups as Mades in the morsel's order. A wide
/// partition merged of them, in one sub-part or in sub-parts of eight or
/// so, and once gone wide after its first or second Made, gathers into
/// the table merged of the Mades in the morsel's order: the same groups
/// in the order of their first rows, each with the same first row and
/// states, the value of its first row among them.
#[test]
fn mades_by_sub_part_give_a_wide_partition_a_tables_groups() {
    for (text, parts) in [(false, 4_usize), (true, 4), (false, 1)] {
        let (plain, fine) = (mades(text, parts), mades_by(text, parts, FINE));
        for part in 0..parts {
            let mut table = GroupTable::new(key(0, text).len(), &calls(), &seed(), usize::MAX);
            for (made, by) in plain.iter().zip(&fine) {
                let bits = fine_bits(made.len(), parts, FINE);
                let place = |at: &u32| (by.hashes[index(*at)], by.firsts[index(*at)]);
                let lying: Vec<(u64, u64)> = by.part_places(part).iter().map(place).collect();
                assert!(lying.is_sorted_by_key(|&(hash, first)| (sub_of(hash, bits), first)), "by sub-part, then as made");
                let mut theirs: Vec<(u64, u64)> =
                    made.part_places(part).iter().map(|at| (made.hashes[index(*at)], made.firsts[index(*at)])).collect();
                theirs.sort_unstable_by_key(|&(hash, first)| (sub_of(hash, bits), first));
                assert_eq!(lying, theirs, "the same groups");
                table.absorb(made, part).unwrap();
            }
            for how in [(0_usize, false, 8_usize), (0, false, usize::MAX), (1, false, 8), (2, true, 8)] {
                assert_eq!(groups(&gathered(&fine, part, how)), groups(&table), "text keys {text}, part {part} of {parts}, {how:?}");
            }
        }
    }
}

/// Verifies: [DESIGN] RULES.md D3901, lines asked for ahead of probes. A
/// table that merges a Made into groups it holds asks for the slots and
/// rows its probes read, and so does a wide partition, and both hold the
/// groups they would hold asking for none.
#[test]
fn merges_ask_for_the_lines_their_probes_read() {
    let handed = mades(true, 1);
    let asked = || ASKED.with(Cell::get);
    let mut table = GroupTable::new(key(0, true).len(), &calls(), &seed(), usize::MAX);
    table.absorb(&handed[0], 0).unwrap();
    let first = asked();
    table.absorb(&handed[1], 0).unwrap();
    assert!(asked() > first.saturating_add(900), "the rows of groups held are asked for too");
    let before = asked();
    let wide = gathered(&handed, 0, (0, false, usize::MAX));
    assert!(asked() > before, "a wide partition asks");
    for made in &handed[2..] {
        table.absorb(made, 0).unwrap();
    }
    assert_eq!(groups(&wide), groups(&table));
}
