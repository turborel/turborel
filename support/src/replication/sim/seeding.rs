//! \[TOOL\] A member seeded at random from a backup of its group and the
//! archive, as REPLICATION.SEED_BACKUP and REPLICATION.SEED_ARCHIVE seed
//! one (RULES.md D1492, D1493, R-TEST-11). A crash that loses a member's
//! journal may make it anew from such a seed instead of empty. Its journal
//! holds the group's first records committed, given its database, and no
//! state, and its database holds them. It recovers from the group, which
//! checks them against the primary's log, and takes the rest from it or
//! fetches the state.

use turborel_replication::Lsn;

use super::super::Journal;
use super::Rng;
use super::world::World;

/// The records a seed holds, the first of `committed`, as many as `rng`
/// chooses, none to all.
pub(super) fn chosen(rng: &mut Rng, committed: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let given = rng.below(u64::try_from(committed.len()).unwrap() + 1);
    committed[..usize::try_from(given).unwrap()].to_vec()
}

/// What a crash is told as in the trail, its journal lost if `lost`, and
/// seeded with `seed` if it was.
pub(super) fn told(seed: Option<&[Vec<u8>]>, lost: bool) -> String {
    match (seed, lost) {
        (Some(records), _) => format!("crashed, its journal lost, seeded with {} records", records.len()),
        (None, true) => "crashed, its journal lost".to_owned(),
        (None, false) => "crashed".to_owned(),
    }
}

impl World {
    /// The records replica `index`'s database is seeded with, taken, if its
    /// last crash seeded it.
    pub(super) fn take_seed(&mut self, index: usize) -> Option<Vec<Vec<u8>>> {
        let at = self.seeded.iter().position(|(i, _)| *i == index)?;
        Some(self.seeded.swap_remove(at).1)
    }
}

/// A journal seeded with `records`, from position 1, each given its
/// database, and durable, as the replication crate's `JournalSeed` writes
/// one.
pub(super) fn journal(records: &[Vec<u8>]) -> Journal {
    let mut journal = Journal::default();
    for (at, record) in (1_u64..).zip(records) {
        journal.persist(Lsn(at), turborel_replication::Record::from(record.as_slice())).unwrap();
    }
    journal.delivered(Lsn(u64::try_from(records.len()).unwrap()));
    journal.flush();
    journal
}
