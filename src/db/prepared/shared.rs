//! \[DESIGN\] What prepared statements keep, shared by every session of a
//! database (RULES.md D610). Statements prepared alike in two sessions find
//! one place for what they keep. They are alike if they have one text, one
//! collation and parameters of the same types. A plan kept there is taken
//! by each execution whose `Key` (`plans.rs`) is the one it was kept with.
//! So a change of the definitions or privileges drops it, and a learned
//! plan is dropped once its tables' rows move (`Learnt::now`).
//!
//! The places are found by an XXH3 hash of what makes statements alike.
//! That is then compared whole, so two statements of one hash share no
//! place unless they are alike. The statements prepared with a place hold
//! it. Once none does, it is gone. Its entry is cleared the next time its
//! hash is found, or by the sweep once the hashes have doubled.
//!
//! An execution reads no cache line another session's execution writes
//! (RULES.md D781). Its statement keeps its own copy of what its place
//! keeps, with the place's count of changes as it was copied. It copies
//! again only once that count has moved. The copy holds its own shared
//! parts, so taking them touches no reference count other sessions touch.
//! The place's lock is taken only to keep a plan and to copy what was kept.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use super::plans::{Kept, Physical};
use crate::error::Result;
use crate::hash::xxhash::{Xxh3Map, xxh3_64};
use crate::physical::Kept as KeptPhysical;
use crate::sync::{lock, read};

/// What a statement prepared alike keeps, and what it was prepared alike
/// in.
#[derive(Debug, Default)]
pub(in crate::db) struct Place {
    alike: String,
    pub(super) kept: RwLock<Option<Kept>>,
    /// The changes of what it keeps, each counted under `kept`'s lock.
    pub(super) changes: AtomicU64,
}

impl Place {
    /// Counts a change of what it keeps, made under `kept`'s lock.
    pub(super) fn changed(&self) {
        self.changes.fetch_add(1, Ordering::Release);
    }
}

/// A prepared statement's own copy of what its place keeps, and the count
/// of the place's changes it was copied at.
#[derive(Debug, Default)]
pub(super) struct Own(Mutex<Option<(u64, Option<Kept>)>>);

impl Own {
    /// What `get` takes of its copy of what `place` keeps. The copy is made
    /// again first if the place changed since.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub(super) fn read<T>(&self, place: &Place, get: impl FnOnce(Option<&Kept>) -> Option<T>) -> Result<Option<T>> {
        let mut own = lock(&self.0)?;
        let changes = place.changes.load(Ordering::Acquire);
        if own.as_ref().is_none_or(|(at, _)| *at != changes) {
            let kept = read(&place.kept)?;
            // The count is read before what is kept. A keep that lands
            // between the two is copied at the next read, never missed.
            *own = Some((changes, kept.as_ref().map(copy)));
        }
        Ok(get(own.as_ref().and_then(|(_, kept)| kept.as_ref())))
    }
}

/// A copy of `kept` holding its own shared parts.
fn copy(kept: &Kept) -> Kept {
    let physical = match &kept.physical {
        Physical::Untried => Physical::Untried,
        Physical::Varies(learnt) => Physical::Varies(learnt.clone()),
        Physical::Learning(learning) => Physical::Learning(learning.clone()),
        Physical::Fixed(plan, reads, learnt) => Physical::Fixed(Arc::new(KeptPhysical::clone(plan)), Arc::from(&reads[..]), learnt.clone()),
    };
    Kept {
        key: kept.key.clone(),
        statement: kept.statement.as_deref().cloned().map(Arc::new),
        specification: kept.specification.as_deref().cloned().map(Arc::new),
        plan: kept.plan.clone(),
        clocked: kept.clocked,
        physical,
    }
}

/// The places of a database's prepared statements, by the hash of what
/// each was prepared alike in.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    places: Mutex<Places>,
}

/// The places by hash, and how many hashes there may be before those whose
/// places are all gone are cleared.
#[derive(Debug, Default)]
struct Places {
    by_hash: Xxh3Map<u64, Vec<Weak<Place>>>,
    sweep_at: usize,
}

/// \[DESIGN\] (RULES.md D3894) The fewest hashes kept before a sweep. A
/// sweep then runs when the hashes have doubled since the last, so its
/// cost is shared by the places made, two visits a hash, whatever this is.
/// It bounds only the hashes of gone places a database keeps unswept, a
/// few kilobytes of words and lists at most.
const SWEEP_FLOOR: usize = 64;

impl Places {
    /// Clears the hashes whose places are all gone, once they have doubled
    /// since the last sweep. Otherwise a text prepared once would keep its
    /// hash for good.
    fn sweep(&mut self) {
        if self.by_hash.len() < self.sweep_at.max(SWEEP_FLOOR) {
            return;
        }
        self.by_hash.retain(|_, found| {
            found.retain(|place| place.strong_count() > 0);
            !found.is_empty()
        });
        self.sweep_at = self.by_hash.len().saturating_mul(2);
    }
}

impl Shared {
    /// The place of a statement prepared alike in `alike`. It is found, or
    /// made if none is held.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the lock is poisoned (RULES.md R-ERR-4).
    pub(in crate::db) fn place(&self, alike: String) -> Result<Arc<Place>> {
        let mut places = lock(&self.places)?;
        places.sweep();
        let found = places.by_hash.entry(xxh3_64(alike.as_bytes())).or_default();
        found.retain(|place| place.strong_count() > 0);
        if let Some(place) = found.iter().filter_map(Weak::upgrade).find(|place| place.alike == alike) {
            return Ok(place);
        }
        let place = Arc::new(Place { alike, kept: RwLock::default(), changes: AtomicU64::default() });
        found.push(Arc::downgrade(&place));
        Ok(place)
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::*;

    /// Verifies: [DESIGN] RULES.md D610. Statements prepared alike share a
    /// place and others do not. A place none holds is gone. MC/DC of finding
    /// one covers alike or not, and held or not.
    #[test]
    fn statements_prepared_alike_share_a_place_while_one_is_held() {
        let shared = Shared::default();
        let first = shared.place("SELECT 1".to_owned()).unwrap();
        let again = shared.place("SELECT 1".to_owned()).unwrap();
        assert!(Arc::ptr_eq(&first, &again), "alike, held");
        let other = shared.place("SELECT 2".to_owned()).unwrap();
        assert!(!Arc::ptr_eq(&first, &other), "not alike");
        let weak = Arc::downgrade(&first);
        drop((first, again));
        assert!(weak.upgrade().is_none());
        let made = shared.place("SELECT 1".to_owned()).unwrap();
        assert_eq!(made.alike, "SELECT 1", "made again once none held it");
        let places = lock(&shared.places).unwrap();
        assert_eq!(places.by_hash.get(&xxh3_64(b"SELECT 1")).map(Vec::len), Some(1), "the gone one cleared");
    }

    /// Verifies: [DESIGN] RULES.md D610. The hashes of texts whose places
    /// are all gone are cleared, so many texts each prepared once do not
    /// keep a hash each. Regression test. Such a hash was kept for good.
    #[test]
    fn the_hashes_of_places_gone_are_cleared() {
        let shared = Shared::default();
        let kept = shared.place("SELECT 0".to_owned()).unwrap();
        for i in 1..=SWEEP_FLOOR.saturating_mul(4) {
            drop(shared.place(format!("SELECT {i}")).unwrap());
        }
        let places = lock(&shared.places).unwrap();
        assert!(places.by_hash.len() <= SWEEP_FLOOR.saturating_mul(2), "{} hashes", places.by_hash.len());
        assert!(places.by_hash.contains_key(&xxh3_64(b"SELECT 0")), "a held place stays");
        drop(kept);
    }

    /// Verifies: [DESIGN] RULES.md D27, R-ERR-4. A lock of the places that
    /// a panic poisoned is reported as SQLCODE -910. Regression test. A
    /// place no other statement could share was made instead.
    #[test]
    fn a_poisoned_lock_of_the_places_is_reported() {
        let shared = Shared::default();
        assert!(catch_unwind(AssertUnwindSafe(|| drop((shared.places.lock(), panic_now())))).is_err());
        assert_eq!(shared.place("SELECT 1".to_owned()).unwrap_err().code, crate::error::Code::Api);
    }

    /// Panics, as a plug-in might while a lock is held.
    fn panic_now() {
        panic!("a plug-in panicked");
    }
}
