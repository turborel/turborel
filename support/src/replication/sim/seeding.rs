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

/// A journal seeded with `records`, from position 1, each given its
/// database, and durable, as the replication crate's `JournalSeed` writes
/// one.
pub(super) fn journal(records: &[Vec<u8>]) -> Journal {
    let mut journal = Journal::default();
    for (at, record) in (1_u64..).zip(records) {
        journal.persist(Lsn(at), record.clone()).unwrap();
    }
    journal.delivered(Lsn(u64::try_from(records.len()).unwrap()));
    journal.flush();
    journal
}
