//! The mutations of a database kept by no group opened again in place once
//! its log failed (RULES.md R-TEST-9, D3820, D3821, D3823). Its changes
//! stopped are what owe the opening again, a try waits for room in its
//! directory, its job's waits are drawn below a ceiling that doubles and
//! begins again after a calm (D3825), the handles of the service ended are
//! fenced, and a database whose log failed closes as a crash leaves it and
//! gives its directory's lock up.
//! A service ended, or whose changes stopped, makes none of the database's
//! own files (D3824). The server gives up the lock of a database it closes
//! whatever the program's close did (D3826). No statement but the
//! opening's own takes the state of a database being opened again, and
//! one asks its service again once it has taken its state (D3827).

use super::super::{Mutation, Package};

/// The integration test of a database whose disk filled twice, created and
/// opened again.
const ROUNDS: &str = "disk_filled::a_database_whose_disk_filled_opens_again_once_it_has_room";
/// The integration test of the close of a database whose log failed.
const CLOSED: &str = "disk_filled::a_database_whose_log_failed_closes_and_gives_its_lock_up";
/// The integration test of statements tried at each write of an opening.
const TRIED: &str = "disk_reopening::no_commit_is_told_done_while_its_database_is_opened_again";

/// Mechanisms of opening a database again in place whose removal must fail
/// their tests.
pub const REOPENED_ALONE: [Mutation; 14] = [
    Mutation {
        name: "alone-stop-owes-nothing",
        package: Package::Core,
        breaks: "a database whose log failed is never opened again, so it takes no change after its disk is freed",
        file: "src/db/standby/alone.rs",
        original: "        Ok(stopped(&st) || self.reopen_marked())",
        replacement: "        Ok(self.reopen_marked())",
        integration: &[ROUNDS, "disk_filled::its_job_opens_a_database_again_each_time_its_disk_is_freed"],
        unit: &[],
    },
    Mutation {
        name: "alone-no-room-tried",
        package: Package::Core,
        breaks: "a database is opened again on a full disk, its files given up for a try that fails, so it serves no reads",
        file: "src/db/standby/alone.rs",
        original: "        self.has_room()?;\n",
        replacement: "",
        integration: &[ROUNDS],
        unit: &[],
    },
    Mutation {
        name: "alone-ceiling-not-doubled",
        package: Package::Core,
        breaks: "the ceiling of the job's waits never grows, so a database the disk keeps stopped is probed each second for good",
        file: "src/db/standby/alone.rs",
        original: "tries.ceiling = ceiling.saturating_mul(2).min(CAP);",
        replacement: "tries.ceiling = ceiling.min(CAP);",
        integration: &[],
        unit: &["db::standby::alone::tests::the_ceiling_begins_again_after_a_calm"],
    },
    Mutation {
        name: "alone-calm-kept-waiting",
        package: Package::Core,
        breaks: "the ceiling never begins again after a calm, so a later failure waits as long as the last",
        file: "src/db/standby/alone.rs",
        original: "                tries.ceiling = BASE;\n",
        replacement: "",
        integration: &[],
        unit: &["db::standby::alone::tests::the_ceiling_begins_again_after_a_calm"],
    },
    Mutation {
        name: "alone-waits-not-jittered",
        package: Package::Core,
        breaks: "every wait is its ceiling, so the databases one full disk stopped try again in step",
        file: "src/db/standby/alone.rs",
        original: "let drawn = random.below(usize::try_from(span.saturating_add(1)).unwrap_or(usize::MAX));",
        replacement: "let drawn = usize::try_from(span).unwrap_or(usize::MAX);",
        integration: &[],
        unit: &["db::standby::alone::tests::waits_are_spread_over_their_range"],
    },
    Mutation {
        name: "fence-open-unmarked",
        package: Package::Core,
        breaks: "a handle of a service ended in place still writes, so an old log's held bytes reach the new log",
        file: "src/files/fence.rs",
        original: "            handle.ended.store(true, Ordering::Release);",
        replacement: "            handle.ended.store(false, Ordering::Release);",
        integration: &[],
        unit: &["files::fence::tests::files_open_as_a_service_ends_in_place_change_no_more"],
    },
    Mutation {
        name: "close-stopped-checkpoints",
        package: Package::Core,
        breaks: "a database whose log failed tries a checkpoint as it closes, fails, and stays open with its lock held",
        file: "src/db/checkpoint.rs",
        original: "        if current.tx.stopped_by().is_some() {\n            self.close_as_left(&files, &current);\n            return Ok(());\n        }\n",
        replacement: "",
        integration: &[CLOSED, "durability::a_commit_whose_sync_fails_is_in_doubt_until_recovered"],
        unit: &[],
    },
    Mutation {
        name: "close-as-left-keeps-lock",
        package: Package::Core,
        breaks: "a database closed as a crash leaves it keeps its directory's lock while a handle lives, so no other opens it",
        file: "src/db/checkpoint/given_up.rs",
        original: "    drop(files.held.lock().unwrap_or_else(PoisonError::into_inner).take());\n",
        replacement: "",
        integration: &[CLOSED],
        unit: &[],
    },
    Mutation {
        name: "close-as-left-syncs",
        package: Package::Core,
        breaks: "a database whose log's sync failed syncs its files as it closes, so a commit whose record the failed sync lost becomes durable",
        file: "src/db/checkpoint/given_up.rs",
        original: "        current.files.forget_unsynced();\n",
        replacement: "",
        integration: &["durability::a_commit_whose_sync_fails_is_in_doubt_until_recovered"],
        unit: &[],
    },
    Mutation {
        name: "served-end-ignored",
        package: Package::Core,
        breaks: "a service ended still makes the database's own files, so an append past a full segment begins one across the stop",
        file: "src/files/served.rs",
        original: "if mode == OpenMode::CreateNew && self.end.ended() && the_databases(FileKind::of(path)) {",
        replacement: "if mode == OpenMode::CreateNew && false && the_databases(FileKind::of(path)) {",
        integration: &[],
        unit: &["files::served::tests::a_service_ended_makes_no_segment_of_its_log"],
    },
    Mutation {
        name: "stop-ends-no-service",
        package: Package::Core,
        breaks: "a stop of the database's changes leaves its service's files making the database's own",
        file: "src/txn/service.rs",
        original: "        self.files_end.end();\n",
        replacement: "",
        integration: &[],
        unit: &["txn::service::tests::a_service_ends_as_its_changes_stop"],
    },
    Mutation {
        name: "server-close-keeps-lock",
        package: Package::Server,
        breaks: "a database whose program's close fails keeps its directory's lock while a handle lives, so OPEN DATABASE is refused by it",
        file: "server/src/databases.rs",
        original: "                let given_up = served.db.close_without_checkpoint();\n                closed.and(given_up)\n",
        replacement: "                closed\n",
        integration: &["databases::filled::a_database_whose_close_fails_gives_its_lock_up_at_once"],
        unit: &[],
    },
    Mutation {
        name: "statements-served-while-opened",
        package: Package::Core,
        breaks: "a statement runs on the state of a database being opened again, which holds no log, so its commit is told done and lost",
        file: "src/db/database/admitted.rs",
        original: "        self.refuse_while_reopening()\n    }\n\n    /// \\[DESIGN\\] Runs `pause` on this thread as its next statement",
        replacement: "        Ok(())\n    }\n\n    /// \\[DESIGN\\] Runs `pause` on this thread as its next statement",
        integration: &[TRIED],
        unit: &[],
    },
    Mutation {
        name: "service-asked-once",
        package: Package::Core,
        breaks: "a statement of a session of the service ended that asked just before the new service began runs in the new one",
        file: "src/db/running.rs",
        original: "self.own_snapshot().and_then(|st| served().map(|()| st))",
        replacement: "self.own_snapshot()",
        integration: &["disk_reopening::a_session_of_the_service_ended_takes_no_state_of_the_next"],
        unit: &[],
    },
];
