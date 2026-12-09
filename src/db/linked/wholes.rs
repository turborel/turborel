//! \[DESIGN\] (RULES.md D1584) A run of an index's whole structure, asked
//! for. A copy following that lost its primary's stream, as a change of a
//! part it never held, is built again of its rows and waits for such a run
//! (`Database::apply_linked`). Its node asks the group's primary for one,
//! naming the index and the position it replayed through
//! (`Database::wanted_wholes`), and asks again until the run comes. The
//! primary logs one as a build does, so every copy takes it. It takes an
//! ask made before the last run it logged as answered, so asks repeated
//! while a run is on its way make one run (`Database::whole_wanted`).
//! Beside it are the test hooks that bring about what such a run mends, a
//! copy's graph scrambled before it replays and a run cut short of the
//! log.

use super::super::Database;
use crate::error::Result;
use crate::log::Lsn;
use crate::sync::lock_builtin;

impl Database {
    /// The indexes of a database following that wait for a run of their
    /// whole structure, by name, and the position it replayed through.
    ///
    /// # Errors
    ///
    /// A database closed.
    pub fn wanted_wholes(&self) -> Result<(Lsn, Vec<String>)> {
        let st = self.snapshot()?;
        let at = lock_builtin(&st.tx.following).replayed;
        let mut names: Vec<String> = st.indexes.iter().filter(|(_, index)| index.awaits_whole()).map(|(name, _)| name.clone()).collect();
        names.sort();
        Ok((at, names))
    }

    /// Logs a run of index `name`'s whole structure, as a member that
    /// replayed through `at` asks. It does not if the database follows
    /// another's log, if it holds no such index or none whose structure
    /// the log holds, or if it logged a run after `at`, which the member
    /// takes yet. Gives whether it logged one.
    ///
    /// # Errors
    ///
    /// The index's, and the log's.
    pub fn whole_wanted(&self, name: &str, at: Lsn) -> Result<bool> {
        let st = self.snapshot()?;
        if st.tx.follows() {
            return Ok(false);
        }
        let Some(index) = st.indexes.get(name).filter(|index| index.structure_seq().is_some()) else { return Ok(false) };
        {
            let mut wholes = lock_builtin(self.wholes());
            if wholes.get(name).is_some_and(|last| *last > at) {
                return Ok(false);
            }
            // Asks met meanwhile are answered by this run.
            if let Some(log) = &st.log {
                wholes.insert(name.to_owned(), log.end());
            }
        }
        st.link_index(name, &**index, true)?;
        Ok(true)
    }
}

#[cfg(feature = "test-hooks")]
std::thread_local! {
    /// The index whose lists the next record of its structure replayed on
    /// this thread finds emptied, and the sequence the record comes after.
    static SCRAMBLED: std::cell::RefCell<Option<(String, u64)>> = const { std::cell::RefCell::new(None) };
}

/// Has the next record of index `name`'s structure replayed on this
/// thread whose changes come after its sequence `after` find its lists
/// emptied, as damaged pages would leave them, so recovery and a copy
/// following meet a list the primary never held.
#[cfg(feature = "test-hooks")]
pub fn scramble_before_replay(name: &str, after: u64) {
    SCRAMBLED.with(|s| *s.borrow_mut() = Some((name.to_owned(), after)));
}

/// Empties `index`'s lists if `name` is the index `scramble_before_replay`
/// named and the record's changes, from `first`, come after the sequence it
/// named.
#[cfg(feature = "test-hooks")]
pub(super) fn scrambled(name: &str, first: u64, index: &dyn crate::index::Index) {
    if SCRAMBLED.with(|s| s.borrow_mut().take_if(|(n, after)| n == name && first > *after).is_some()) {
        index.scramble_structure();
    }
}

/// \[DESIGN\] (RULES.md D1584) The bytes of a piece of index `name`'s
/// records while `cut_next_run` cuts them. None but in a test.
pub(super) fn cut_of(name: &str) -> Option<usize> {
    #[cfg(feature = "test-hooks")]
    if let Ok(cut) = CUT.lock() {
        return cut.iter().find(|(n, _, _)| n == name).map(|(_, bytes, _)| *bytes);
    }
    let _ = name;
    None
}

/// Whether the next record of index `name` reaches the log: always, but
/// in a test, after the first while `cut_next_run` cuts them.
pub(super) fn reaches_log(name: &str) -> bool {
    #[cfg(feature = "test-hooks")]
    if let Ok(mut cut) = CUT.lock()
        && let Some((_, _, first)) = cut.iter_mut().find(|(n, _, _)| n == name)
    {
        return std::mem::replace(first, false);
    }
    let _ = name;
    true
}

/// Each index whose records `cut_next_run` cuts, their pieces' bytes, and
/// whether the first is yet to come. It is keyed by the index's name, so
/// tests running at once on indexes of their own names never meet each
/// other's cuts.
#[cfg(feature = "test-hooks")]
static CUT: std::sync::Mutex<Vec<(String, usize, bool)>> = std::sync::Mutex::new(Vec::new());

/// Has no record of index `name`'s structure logged from now on reach the
/// log, as a crash before the first record of a run was appended leaves
/// it. `cut_next_run` of `name` and 0 ends it.
#[cfg(feature = "test-hooks")]
pub fn lose_next_run(name: &str) {
    if let Ok(mut cut) = CUT.lock() {
        cut.retain(|(n, _, _)| n != name);
        cut.push((name.to_owned(), usize::MAX, false));
    }
}

/// Has the records of index `name`'s structure logged from now on cut
/// into pieces of `bytes`, of which only the first reaches the log, as a
/// crash that synced the first records of a run and not the rest leaves
/// it. A `bytes` of 0 ends the cut of `name` and leaves every other
/// index's alone.
#[cfg(feature = "test-hooks")]
pub fn cut_next_run(name: &str, bytes: usize) {
    if let Ok(mut cut) = CUT.lock() {
        cut.retain(|(n, _, _)| n != name);
        if bytes > 0 {
            cut.push((name.to_owned(), bytes, true));
        }
    }
}
