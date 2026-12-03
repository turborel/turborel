//! \[DESIGN\] What a test reads of an IVF index's lists, built for tests
//! and the feature `test-hooks` alone (RULES.md D1529). It gives each live
//! entry's row and stored vector, and each invariant of the lists found
//! broken. Each entry, a row and its vector's hash, is in exactly one list,
//! the list of the centroid nearest its stored vector, as an insert puts
//! it (`Shape::assign`).

use std::collections::BTreeMap;

use super::write::floats_of;
use super::{Ivf, Shape, lists};
use crate::disk::pager::PageId;
use crate::engine::hnsw::Held;
use crate::error::Result;

/// An entry as the checks read it, its list, row, vector hash and the list
/// its stored vector is assigned.
type Listed = (usize, u64, u64, usize);

impl Ivf {
    /// `vector` as an insert now stores it, read back of its code under
    /// the codebook if it has one (`Shape::payload`).
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn kept_vector(&self, vector: &[f32]) -> Result<Vec<f32>> {
        let (mut payload, mut stored) = (Vec::new(), Vec::new());
        self.snapshot()?.payload(vector, (&mut payload, &mut stored));
        Ok(stored)
    }

    /// Each live entry's row and stored vector, and each invariant of the
    /// lists found broken.
    ///
    /// # Errors
    ///
    /// The buffer pool's; SQLCODE -916 for a malformed page.
    pub fn held(&self) -> Result<Held> {
        let shape = self.snapshot()?;
        let mut read = (Vec::new(), Vec::new());
        for (list, head) in shape.heads.iter().enumerate() {
            self.read_list(&shape, (list, *head), &mut read)?;
        }
        let (held, listed) = read;
        Ok((held, once(&listed)))
    }

    /// Adds each live entry of list `list`, its first page `first`, to
    /// `held` and `listed`.
    ///
    /// # Errors
    ///
    /// The buffer pool's; SQLCODE -916 for a malformed page.
    fn read_list(
        &self,
        shape: &Shape,
        (list, first): (usize, PageId),
        (held, listed): &mut (Vec<(u64, Vec<f32>)>, Vec<Listed>),
    ) -> Result<()> {
        let (mut next, mut page) = (Some(first), Vec::new());
        while let Some(at) = next {
            next = lists::read_page(&self.inner.pool, self.inner.file, at, &mut page)?;
            let live = page.chunks_exact(shape.layout.width).filter_map(|entry| Some((lists::fields(entry)?, entry)));
            for ((row, _, hash), entry) in live.filter(|((_, count, _), _)| *count > 0) {
                let mut stored = vec![0.0_f32; self.inner.dims];
                let payload = entry.get(lists::ENTRY_HEAD..).unwrap_or_default();
                match &shape.codec {
                    Some(codec) => codec.decode(payload, &mut stored),
                    None => floats_of(payload, &mut stored),
                }
                listed.push((list, row, hash, shape.assign(&self.inner.metric, &stored)));
                held.push((row, stored));
            }
        }
        Ok(())
    }
}

impl Ivf {
    /// Its trained state, as the log holds it, and the rows of each list's
    /// live entries, ascending (RULES.md D1580).
    ///
    /// # Errors
    ///
    /// The buffer pool's; SQLCODE -916 for a malformed page.
    pub fn listed(&self) -> Result<crate::index::Listed> {
        let shape = self.snapshot()?;
        let mut lists = Vec::with_capacity(shape.heads.len());
        for (list, head) in shape.heads.iter().enumerate() {
            let mut read = (Vec::new(), Vec::new());
            self.read_list(&shape, (list, *head), &mut read)?;
            let mut rows: Vec<u64> = read.0.into_iter().map(|(row, _)| row).collect();
            rows.sort_unstable();
            lists.push(rows);
        }
        Ok((super::logged::state_bytes(&shape), lists))
    }
}

/// Each entry of `listed` in more than one list, or in a list other than
/// its stored vector's.
fn once(listed: &[Listed]) -> Vec<String> {
    let mut broken = Vec::new();
    let mut lists: BTreeMap<(u64, u64), Vec<usize>> = BTreeMap::new();
    for &(list, row, hash, assigned) in listed {
        lists.entry((row, hash)).or_default().push(list);
        if list != assigned {
            broken.push(format!("row {row} is in list {list}, not its centroid's list {assigned}"));
        }
    }
    for ((row, _), held) in lists.iter().filter(|(_, held)| held.len() > 1) {
        broken.push(format!("row {row} is in lists {held:?}, not one"));
    }
    broken
}

#[cfg(test)]
mod tests {
    use super::once;

    /// Verifies: [DESIGN] RULES.md D1529. Entries each in their centroid's
    /// list break no invariant, two of one row's vectors among them. An
    /// entry in two lists, and one in a list not its centroid's, are each
    /// found.
    #[test]
    fn lists_broken_invariants_are_each_found() {
        assert_eq!(once(&[(0, 1, 10, 0), (1, 2, 20, 1), (1, 2, 21, 1)]), Vec::<String>::new());
        let found = once(&[(0, 1, 10, 0), (1, 1, 10, 0), (1, 3, 30, 0)]);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.iter().any(|f| f.contains("lists [0, 1]")), "{found:?}");
        assert_eq!(found.iter().filter(|f| f.contains("not its centroid's")).count(), 2, "{found:?}");
    }
}
