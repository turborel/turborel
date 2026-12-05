//! The mutations of an owner's password recovered on a replica group and
//! of a member taken out as a group of one (R-TEST-9, RULES.md D2910 to
//! D2916). Of the recovery, the owner's verifier replaced whatever it is,
//! a request never dropped as superseded, the verifier held never noted,
//! and the request never removed. Of the take-out, the records held left
//! uncommitted, the member taken out again though alone, the numbers the
//! group gave forgotten, and the request never removed. Of the commands,
//! the directory written while a server holds it, and a directory of no
//! journal taken. Of a login refused as its database is opened again
//! (RULES.md D2918), its SQLSTATE shared with other refusals, and a
//! client's round made again never, or past its connect timeout. Of the
//! outcome (RULES.md D3270 to D3276), its end and its asking left
//! unkept, its position dropped, its file not read as the node starts nor
//! written by the command, any flag read as set, and its row shown to
//! every user. Of a look at the request, one a reopen in place ran
//! during taken as of a database with no owner (RULES.md D3451). Of the
//! note made as the node starts (RULES.md D3560), it made again over one
//! made before, and never made.

use super::super::{Mutation, Package};

/// The node's steps of an owner recovery.
const OWNER: &str = "server/src/replication/owner.rs";
/// The journal's state taken out.
const TAKEN: &str = "replication/src/vr/recovery.rs";
/// The commands on a stopped member.
const MEMBER: &str = "turboreld/src/member.rs";
/// The test of the primary's replacement.
const REPLACES: &str = "replication::owner::tests::a_recovery_replaces_only_the_noted_verifier";
/// The test of a request superseded.
const SUPERSEDED: &str = "replication::owner::tests::a_request_superseded_is_dropped_and_kept_so";
/// The test of a node's steps.
const STEPS: &str = "replication::owner::tests::a_node_notes_asks_and_removes_its_request";
/// The test of the note made as the node starts.
const NOTES: &str = "replication::owner::tests::a_node_notes_as_it_starts_so_a_later_password_supersedes";
/// The test of the state taken out.
const ALONE: &str = "vr::recovery::tests::a_member_taken_out_enters_the_next_epoch_alone";
/// The test of a member alone already.
const KEPT: &str = "vr::recovery::tests::a_member_alone_already_is_kept_and_one_of_no_state_refused";
/// The program's test of a group recovering its owner's password.
const RECOVERS: &str = "recovered::a_group_recovers_its_owners_lost_password";
/// The client's test of a round made again.
const AGAIN: &str = "failover::again::tests::a_round_refused_for_a_reopen_is_made_again_within_the_timeout";
/// The test of an outcome's file.
const READS_BACK: &str = "replication::outcome::tests::an_outcome_reads_back";
/// The program's test of the outcome kept and shown.
const SHOWN: &str = "recovery_outcome::a_recovery_outcome_is_kept_and_shown";
/// The outcome's file and view.
const OUTCOME: &str = "server/src/replication/outcome.rs";
/// The test of a look during a reopen.
const REOPENED: &str = "replication::owner::tests::a_look_during_a_reopen_decides_nothing";
/// The program's test of a member taken out and grown back.
const GROWS: &str = "taken_out::a_member_taken_out_grows_back_to_three";

/// Each mechanism taken away, which its test must then fail.
pub const OWNER_RECOVERY: [Mutation; 23] = [
    Mutation {
        name: "owner-recovery-replaces-any",
        package: Package::Server,
        breaks: "the primary replaces the owner's verifier whatever it is, so an ask made again undoes a later change",
        file: OWNER,
        original: "if db.verifier(&owner)?.unwrap_or_default() == *expected {",
        replacement: "if db.verifier(&owner).is_ok() {",
        integration: &[],
        unit: &[REPLACES],
    },
    Mutation {
        name: "owner-recovery-never-superseded",
        package: Package::Server,
        breaks: "a request whose noted verifier was replaced by another is asked on, never dropped",
        file: OWNER,
        original: "if held == staged.verifier || held != expected {",
        replacement: "if held == staged.verifier {",
        integration: &[],
        unit: &[SUPERSEDED],
    },
    Mutation {
        name: "owner-recovery-unnoted",
        package: Package::Server,
        breaks: "the verifier the member held is not noted beside the request, so a crash forgets it",
        file: OWNER,
        original: "staged::restage_owner_recovery(fs, dir, &Staged { expected: Some(held), ..staged })",
        replacement: "Ok(())",
        integration: &[],
        unit: &[STEPS, NOTES],
    },
    Mutation {
        name: "owner-recovery-noted-again",
        package: Package::Server,
        breaks: "a verifier noted already is noted again at the next start, so a password set since is taken for the lost one",
        file: OWNER,
        original: "if staged.expected.is_some() {",
        replacement: "if false {",
        integration: &[],
        unit: &[NOTES],
    },
    Mutation {
        name: "owner-recovery-noted-never",
        package: Package::Turboreld,
        breaks: "the node never notes the owner's verifier as it starts, so every recovery is dropped as superseded",
        file: "server/src/replication.rs",
        original: "owner::note(db, (&db.file_system()?, &self.dir.0))?;",
        replacement: "",
        integration: &[RECOVERS],
        unit: &[],
    },
    Mutation {
        name: "owner-recovery-kept",
        package: Package::Server,
        breaks: "a request done is never removed, and is asked again at every start",
        file: OWNER,
        original: "staged::remove(fs, dir, OWNER_RECOVERY_REQUEST)?;",
        replacement: "",
        integration: &[],
        unit: &[STEPS],
    },
    Mutation {
        name: "taken-out-uncommitted",
        package: Package::Replication,
        breaks: "a member taken out keeps the commit-number it had, its records past it not committed by its new group",
        file: TAKEN,
        original: "commit: op,",
        replacement: "commit: state.commit,",
        integration: &[],
        unit: &[ALONE],
    },
    Mutation {
        name: "taken-out-again",
        package: Package::Replication,
        breaks: "a member alone already is taken out again, entering another epoch",
        file: TAKEN,
        original: "if state.configuration.iter().map(|m| m.id).eq([me.id]) {",
        replacement: "if state.configuration.is_empty() {",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "taken-out-numbers-forgotten",
        package: Package::Replication,
        breaks: "a member taken out forgets the highest number its group gave, so an old member's number is given again",
        file: TAKEN,
        original: "highest: state.highest.max(me.id.0),",
        replacement: "highest: me.id.0,",
        integration: &[],
        unit: &[ALONE],
    },
    Mutation {
        name: "taken-out-request-kept",
        package: Package::Turboreld,
        breaks: "the request to start alone is never removed once the node serves",
        file: "server/src/replication.rs",
        original: "let removed = db.file_system().and_then(|fs| staged::remove(&fs, &dir, staged::ALONE_REQUEST));",
        replacement: "let removed: turborel::error::Result<()> = Ok(());",
        integration: &[GROWS],
        unit: &[],
    },
    Mutation {
        name: "member-unlocked",
        package: Package::Turboreld,
        breaks: "a request is written into a member's directory while its server holds it",
        file: MEMBER,
        original: "let held = fs.lock(&dir.join(LOCK))",
        replacement: "let held = Ok::<(), SqlError>(())",
        integration: &[RECOVERS, GROWS],
        unit: &[],
    },
    Mutation {
        name: "member-without-journal",
        package: Package::Turboreld,
        breaks: "a directory holding no member's journal is taken, as of a member that never ran",
        file: MEMBER,
        original: "if !fs.exists(&dir.join(JOURNAL)).map_err(failed)? {",
        replacement: "if false {",
        integration: &["recovered::user_recover_alone_and_on_no_member", "taken_out::alone_is_refused_but_on_a_member_that_ran"],
        unit: &[],
    },
    Mutation {
        name: "reopen-refusal-shared",
        package: Package::Core,
        breaks: "a login refused while the database is opened again has the SQLSTATE other refusals have, so no client tells it",
        file: "src/db/database/service.rs",
        original: "\n        Err(SqlError::new(Code::Connection, msg).with_state(SqlState::REOPENING))",
        replacement: "\n        Err(SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_REJECTED))",
        integration: &[],
        unit: &["db::database::tests::a_change_is_refused_only_for_a_call_of_a_service_ended"],
    },
    Mutation {
        name: "reopen-never-made-again",
        package: Package::Client,
        breaks: "a client's round refused for a reopen is never made again",
        file: "client/src/failover/again.rs",
        original: "within && tried.iter().any(|(_, failure)| reopening(failure))",
        replacement: "within && tried.is_empty()",
        integration: &[],
        unit: &[AGAIN],
    },
    Mutation {
        name: "reopen-made-again-unbounded",
        package: Package::Client,
        breaks: "a client's round refused for a reopen is made again past its connect timeout, or with none",
        file: "client/src/failover/again.rs",
        original: "limit.is_some_and(|limit| spent.saturating_add(pause) < limit)",
        replacement: "true",
        integration: &[],
        unit: &[AGAIN],
    },
    Mutation {
        name: "outcome-end-unkept",
        package: Package::Server,
        breaks: "a recovery recovered or superseded is not kept as its outcome before its request is removed",
        file: OWNER,
        original: "stepped(shown, (fs, dir), state, lsn)?;",
        replacement: "",
        integration: &[],
        unit: &[STEPS, SUPERSEDED],
    },
    Mutation {
        name: "outcome-asked-unkept",
        package: Package::Server,
        breaks: "a recovery asked of the primary is not kept as ASKED",
        file: OWNER,
        original: "stepped(shown, (fs, dir), State::Asked, None)?;",
        replacement: "",
        integration: &[],
        unit: &[STEPS],
    },
    Mutation {
        name: "outcome-position-dropped",
        package: Package::Turboreld,
        breaks: "a recovery recovered shows no position of the log",
        file: OWNER,
        original: "(State::Recovered, db.applied_position()?)",
        replacement: "(State::Recovered, None)",
        integration: &[SHOWN],
        unit: &[],
    },
    Mutation {
        name: "outcome-unread",
        package: Package::Turboreld,
        breaks: "a node started again forgets the outcome its member kept",
        file: OWNER,
        original: "Shown::of(super::outcome::kept(&fs, &dir)?)",
        replacement: "Shown::of(None)",
        integration: &[SHOWN],
        unit: &[],
    },
    Mutation {
        name: "outcome-unstaged",
        package: Package::Turboreld,
        breaks: "`user recover` keeps no outcome STAGED, so when it was staged is not known",
        file: MEMBER,
        original: "outcome::keep(fs, dir, &outcome::Outcome::staged_now()).map_err(|e| e.to_string())?;",
        replacement: "",
        integration: &[SHOWN],
        unit: &[],
    },
    Mutation {
        name: "outcome-flag-loose",
        package: Package::Server,
        breaks: "a flag of an outcome's file other than 0 or 1 is read as set, not refused as corrupt",
        file: OUTCOME,
        original: "        _ => Err(r.corrupt(\"its flag is neither 0 nor 1\")),",
        replacement: "        _ => Ok(true),",
        integration: &[],
        unit: &[READS_BACK],
    },
    Mutation {
        name: "outcome-shown-to-all",
        package: Package::Turboreld,
        breaks: "a user holding neither MONITOR nor REPLICATION_ADMIN sees the outcome",
        file: OUTCOME,
        original: "if !seen.administers_replication() && !seen.may_monitor() {",
        replacement: "if false {",
        integration: &[SHOWN],
        unit: &[],
    },
    Mutation {
        name: "owner-recovery-look-during-reopen",
        package: Package::Server,
        breaks: "a look that ran while the database was opened again reads no owner and ends the asking, so the outcome stays ASKED",
        file: OWNER,
        original: "    let service = db.login_service()?;\n    let owner = db.owner()?;\n    let held = match &owner {\n        Some(owner) => db.verifier(owner)?.unwrap_or_default(),\n        None => Vec::new(),\n    };\n    db.refuse_reopened_since(service)?;\n",
        replacement: "    let owner = db.owner()?;\n    let held = match &owner {\n        Some(owner) => db.verifier(owner)?.unwrap_or_default(),\n        None => Vec::new(),\n    };\n",
        integration: &[],
        unit: &[REOPENED],
    },
];
