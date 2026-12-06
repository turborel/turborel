//! The mutations of a store's journal cover a sync that skips the
//! journal, a claim whose manifest names no journal, an opener without
//! the journal let in, a journal of any id given up, a replay that skips
//! a file's writes, a flush that settles no file, a close that leaves the
//! journal named, the program's discard that names nothing, the event of
//! a discard not told, and a flush period not of its derivation
//! (RULES.md R-TEST-9, D3592 to D3596).

use super::super::{Mutation, Package};

/// The test of a commit the journal alone acknowledged and a crash.
const CRASH: &str = "store::journals::a_commit_the_journal_acknowledged_survives_a_crash_before_its_flush";
/// The test of a journal given up by its id.
const DISCARD: &str = "store::journals::a_journal_given_up_opens_the_store_at_its_last_manifest";
/// The test of a crash at each change of a flush.
const FLUSH: &str = "store::journals::a_crash_at_each_change_of_a_flush_is_replayed";

/// The mutations of the store's journal, in the order they run.
pub const JOURNALS: [Mutation; 10] = [
    Mutation {
        name: "journal-sync-to-store",
        package: Package::Core,
        breaks: "a sync of a journaled space waits for the store's puts, so a commit waits on the store instead of the journal acknowledging it",
        file: "src/disk/store/handle.rs",
        original: "                if self.space.journal_sync(&self.shared, &self.file)? {",
        replacement: "                if self.space.journal_sync(&self.shared, &self.file)? && false {",
        integration: &[CRASH],
        unit: &[],
    },
    Mutation {
        name: "journal-claim-unnamed",
        package: Package::Core,
        breaks: "a claim's manifest names no journal, so an opener without it opens the store without the commits it acknowledged",
        file: "src/disk/store/space.rs",
        original: "        let claim = Manifest { seq: found.seq.saturating_add(1), epoch, journal: taken.mark.clone(), ..found };",
        replacement: "        let claim = Manifest { seq: found.seq.saturating_add(1), epoch, journal: None, ..found };",
        integration: &[CRASH],
        unit: &[],
    },
    Mutation {
        name: "journal-missing-opened",
        package: Package::Core,
        breaks: "an opener without the journal the newest manifest names opens the store, losing the commits it acknowledged",
        file: "src/disk/store/journal.rs",
        original: "            Some(mark) => Err(missing(dir, mark)),",
        replacement: "            Some(_) => Ok(Taken::default()),",
        integration: &[CRASH, DISCARD],
        unit: &[],
    },
    Mutation {
        name: "journal-any-given-up",
        package: Package::Core,
        breaks: "a journal of another id given up gives up the journal the manifest names",
        file: "src/disk/store/journal.rs",
        original: "    let given_up = |mark: &Mark| options.and_then(|o| o.discard.as_deref()) == Some(mark.id.as_str());",
        replacement: "    let given_up = |_: &Mark| options.and_then(|o| o.discard.as_deref()).is_some();",
        integration: &[DISCARD],
        unit: &[],
    },
    Mutation {
        name: "journal-writes-unreplayed",
        package: Package::Core,
        breaks: "a claim replays no file's writes, so commits the journal alone acknowledged are lost",
        file: "src/disk/store/space/journaled.rs",
        original: "                Record::Write(write) => self.apply_write(shared, &write)?,",
        replacement: "                Record::Write(_) => {}",
        integration: &[CRASH, FLUSH],
        unit: &[],
    },
    Mutation {
        name: "journal-flush-unsettled",
        package: Package::Core,
        breaks: "a flush puts a manifest covering the journal but none of the files it changed, so their writes are lost",
        file: "src/disk/store/space/journaled.rs",
        original: "            if file.changed()? {",
        replacement: "            if false && file.changed()? {",
        integration: &[CRASH, FLUSH],
        unit: &[],
    },
    Mutation {
        name: "journal-close-named",
        package: Package::Core,
        breaks: "a close leaves the manifest naming the journal it removed, so no opener takes the space after",
        file: "src/disk/store/space/journaled.rs",
        original: "        let ended = self.commit_flushing(shared, Some(&journal), |live, _| live.mark = None);",
        replacement: "        let ended = self.commit_flushing(shared, Some(&journal), |_, _| ());",
        integration: &[CRASH],
        unit: &[],
    },
    Mutation {
        name: "journal-discard-unnamed",
        package: Package::Turboreld,
        breaks: "turboreld --discard-journal gives no journal up, so the database is refused still",
        file: "turboreld/src/lib.rs",
        original: "    discard.map(|id| db.discard_journal(id)).transpose().map_err(|e| e.to_string())?;",
        replacement: "    let _unused = discard;",
        integration: &["journal::the_program_gives_a_journal_up_by_its_id"],
        unit: &[],
    },
    Mutation {
        name: "journal-discard-untold",
        package: Package::Core,
        breaks: "a database opened with its journal given up does not tell journal_discarded",
        file: "src/db/backup/journaled.rs",
        original: "            self.emit(&Event::JournalDiscarded(journal));",
        replacement: "            let _unused = journal;",
        integration: &[DISCARD],
        unit: &[],
    },
    Mutation {
        name: "journal-flush-period",
        package: Package::Core,
        breaks: "STORAGE.JOURNAL_FLUSH_MS defaults to a period not of its derivation",
        file: "src/settings/storage.rs",
        original: "const JOURNAL_FLUSH_MS: i128 = 1_000;",
        replacement: "const JOURNAL_FLUSH_MS: i128 = 2_000;",
        integration: &[],
        unit: &["settings::storage::tests::the_journals_defaults_are_derived"],
    },
];
