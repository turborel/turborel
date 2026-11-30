//! The parts of the index contract every method serves, whatever it
//! answers: its entries counted, each given once by `Probe::All` under
//! the key the index declares, found by key, and loaded as inserted
//! (RULES.md R-SAFE-3, D34, D85, D443); and the parts a capability names,
//! a function predicate's candidates and an approximate search's.

use std::sync::Arc;

use turborel::error::Result;
use turborel::index::{Index, IndexMethod, Key, KeyOrder, NearestQuery, NearestSupport, Predicate, Probe};
use turborel::memory::MemoryBudget;
use turborel::spill::{Area, WorkAreas};
use turborel::storage::RowId;
use turborel::value::{DataType, Value};

/// The bytes a load's work areas and an approximate search's candidates
/// may hold, more than the contract's few entries need.
const BUDGET_BYTES: usize = 1 << 26;
/// The bytes a load sorts in memory before it spills.
const AREA_BYTES: usize = 1 << 20;
/// The bytes of records a load's run gathers before it writes them.
const AREA_BATCH: usize = 1 << 16;

/// The entries the contract makes, each a key's place in a case's keys
/// and a row: a key of two rows, and a row of two keys, as two versions
/// of a row with keys apart are (RULES.md D443).
pub const PAIRS: [(usize, RowId); 6] = [(0, 1), (1, 2), (1, 3), (2, 4), (0, 5), (2, 5)];

/// An index method and what an index of it is made on: its key's types,
/// and three keys of them, each unlike the others.
pub struct Keyed<'a> {
    pub method: &'a dyn IndexMethod,
    pub types: &'a [DataType],
    pub keys: &'a [Key; 3],
    /// What makes each new index of the case, if not `IndexMethod::create`,
    /// as a temporary table's instance makes its own.
    pub make: Option<&'a dyn Fn() -> Arc<dyn Index>>,
}

impl Keyed<'_> {
    /// A new index of the case.
    fn made(&self) -> Arc<dyn Index> {
        match self.make {
            Some(make) => make(),
            None => Arc::from(self.method.create(self.types).unwrap()),
        }
    }

    /// The key of `at`, a place in its keys.
    fn key(&self, at: usize) -> &Key {
        &self.keys[at]
    }
}

/// The key an entry of `key` is under in `index`: its projection's, if
/// the index declares one (RULES.md D85).
fn projected(index: &dyn Index, key: &Key) -> Key {
    index.key_projection().map_or_else(|| key.clone(), |p| p.project(key).unwrap())
}

/// `pairs` as compared: each key as its text shows it, in order.
fn shown(pairs: impl IntoIterator<Item = (Key, RowId)>) -> Vec<(String, RowId)> {
    let mut out: Vec<(String, RowId)> = pairs.into_iter().map(|(k, id)| (format!("{k:?}"), id)).collect();
    out.sort();
    out
}

/// What `Probe::All` gives of `index`, read whole.
fn all(index: &Arc<dyn Index>) -> Vec<(String, RowId)> {
    let given: Vec<(Key, RowId)> = Arc::clone(index).search(&Probe::All, KeyOrder::Ascending).collect::<Result<_>>().unwrap();
    shown(given)
}

/// What `Probe::All` must give of `index` holding `pairs`: each pair of a
/// declared key and a row once.
fn held(index: &dyn Index, case: &Keyed<'_>, pairs: &[(usize, RowId)]) -> Vec<(String, RowId)> {
    let mut out = shown(pairs.iter().map(|&(k, id)| (projected(index, case.key(k)), id)));
    out.dedup();
    out
}

/// Checks `rows` and `key_rows` of each key of `case` in `index`, holding
/// `pairs`: the same rows, each once; of an index whose keys are its
/// own, the rows of that key exactly; of one that projects them, every
/// row of that key and none but of a key alike by the projection.
fn rows_contract(index: &Arc<dyn Index>, case: &Keyed<'_>, pairs: &[(usize, RowId)]) {
    let name = case.method.name();
    for at in 0..case.keys.len() {
        let key = case.key(at);
        let mut rows = index.rows(key).unwrap();
        rows.sort_unstable();
        let mut taken: Vec<RowId> = Arc::clone(index).key_rows(key).collect::<Result<_>>().unwrap();
        taken.sort_unstable();
        assert_eq!(taken, rows, "{name}: a key's rows as read are its rows");
        let mut once = rows.clone();
        once.dedup();
        assert_eq!(once, rows, "{name}: each row of key {at} once");
        let of = |alike: &dyn Fn(usize) -> bool| {
            let mut ids: Vec<RowId> = pairs.iter().filter(|(k, _)| alike(*k)).map(|(_, id)| *id).collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };
        let exact = of(&|k| k == at);
        if index.key_projection().is_none() {
            assert_eq!(rows, exact, "{name}: the rows of key {at}");
            continue;
        }
        let declared = projected(&**index, key);
        let alike = of(&|k| projected(&**index, case.key(k)) == declared);
        assert!(exact.iter().all(|id| rows.contains(id)), "{name}: every row of key {at}, {rows:?}");
        assert!(rows.iter().all(|id| alike.contains(id)), "{name}: only rows of keys alike to key {at}, {rows:?}");
    }
}

/// Checks the entries contract of `case`: a new index is empty; after
/// the inserts of `PAIRS`, `Probe::All` gives each pair once, under its
/// declared key, and each key's rows are found; entries are counted, a
/// pair inserted twice staying until removed twice, and a row's entry of
/// one key staying as its entry of another is removed; removing a pair
/// it does not hold changes nothing.
pub fn entries_contract(case: &Keyed<'_>) {
    let name = case.method.name();
    let index = case.made();
    assert!(all(&index).is_empty(), "{name}: a new index is empty");
    for (k, id) in PAIRS {
        index.insert(case.key(k).clone(), id).unwrap();
    }
    assert_eq!(all(&index), held(&*index, case, &PAIRS), "{name}: every pair once, under its declared key");
    rows_contract(&index, case, &PAIRS);
    index.insert(case.key(1).clone(), 2).unwrap();
    assert_eq!(all(&index), held(&*index, case, &PAIRS), "{name}: a pair inserted twice is given once");
    index.remove(case.key(1), 2).unwrap();
    assert_eq!(all(&index), held(&*index, case, &PAIRS), "{name}: one insert of the pair left");
    rows_contract(&index, case, &PAIRS);
    index.remove(case.key(1), 2).unwrap();
    index.remove(case.key(1), 99).unwrap();
    let left = [(0, 1), (1, 3), (2, 4), (0, 5), (2, 5)];
    assert_eq!(all(&index), held(&*index, case, &left), "{name}: the pair taken back, and an absent one changing nothing");
    index.remove(case.key(0), 5).unwrap();
    let left = [(0, 1), (1, 3), (2, 4), (2, 5)];
    assert_eq!(all(&index), held(&*index, case, &left), "{name}: a row's entry of another key kept");
    rows_contract(&index, case, &left);
}

/// Checks that loading `PAIRS` into a new index of `case` leaves it as
/// inserting each would (`Index::load`).
pub fn load_contract(case: &Keyed<'_>) {
    let name = case.method.name();
    let index = case.made();
    let work = WorkAreas::new(MemoryBudget::new(BUDGET_BYTES));
    let mut entries = PAIRS.iter().map(|&(k, id)| Ok((case.key(k).clone(), id)));
    index.load(&mut entries, (&work, Area::new(AREA_BYTES, AREA_BATCH))).unwrap();
    assert_eq!(all(&index), held(&*index, case, &PAIRS), "{name}: a load leaves what inserts would");
    rows_contract(&index, case, &PAIRS);
}

/// The arguments of `predicate`'s call of a row whose key is `key`, the
/// probe's `value` the other.
fn arguments(predicate: &Predicate, key: &Key, value: &Value) -> Vec<Value> {
    let column = key.0[predicate.column].clone();
    match predicate.argument {
        Some(1) => vec![value.clone(), column],
        Some(_) | None => vec![column, value.clone()],
    }
}

/// Checks each of `calls`, a predicate and its other argument, on an
/// index of `case` holding `PAIRS`: the method declares it supports the
/// call, and a search gives each pair at most once, every row whose key
/// the call is true of among them (RULES.md D34).
pub fn predicate_contract(case: &Keyed<'_>, calls: &[(Predicate, Value)]) {
    let name = case.method.name();
    let index = case.made();
    for (k, id) in PAIRS {
        index.insert(case.key(k).clone(), id).unwrap();
    }
    for (predicate, value) in calls {
        assert!(case.method.supports_predicate(predicate, case.types), "{name} supports {predicate:?}");
        let probe = Probe::Predicate { predicate: Box::new(predicate.clone()), value: value.clone() };
        let found = shown(Arc::clone(&index).search(&probe, KeyOrder::Ascending).collect::<Result<Vec<_>>>().unwrap());
        let mut once = found.clone();
        once.dedup();
        assert_eq!(once, found, "{name}: each pair of {value} once");
        for (k, id) in PAIRS {
            let true_of = matches!(predicate.function.0.call(&arguments(predicate, case.key(k), value)).unwrap(), Value::Bool(true));
            assert!(!true_of || found.iter().any(|(_, r)| *r == id), "{name}: row {id}, a match of {value}, found");
        }
    }
}

/// Checks `query`, an approximate search, on an index of `case` holding
/// `PAIRS`: the method declares it serves it approximately, and the
/// candidates the index gives, if it gives any, are each a row it holds,
/// each pair once (`Approximation`, RULES.md D94).
pub fn approximate_contract(case: &Keyed<'_>, query: &NearestQuery) {
    let name = case.method.name();
    assert_eq!(case.method.supports_nearest(query, case.types), NearestSupport::Approximate, "{name}");
    let index = case.made();
    for (k, id) in PAIRS {
        index.insert(case.key(k).clone(), id).unwrap();
    }
    let budget = MemoryBudget::new(BUDGET_BYTES);
    let Some(stream) = Arc::clone(&index).approximate(query, &budget, None).unwrap() else { return };
    let given: Vec<(String, RowId)> = shown(stream.map(|c| c.map(|(_, key, row)| (key, row))).collect::<Result<Vec<_>>>().unwrap());
    let mut once = given.clone();
    once.dedup();
    assert_eq!(once, given, "{name}: each candidate once");
    assert!(given.iter().all(|(_, row)| PAIRS.iter().any(|(_, id)| id == row)), "{name}: candidates of rows it holds, {given:?}");
}
