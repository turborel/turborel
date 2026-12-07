//! The mutations of logins to a member that holds none of its group's
//! state (RULES.md R-TEST-9, D4200, D4201). A database made anew in a
//! directory marked made again is not noted so, or one made new in an
//! empty directory is; the note outlasts the first record the database
//! holds; a database whose log was lost takes logins; a login begins its
//! service without asking; the mark goes as the catalog is made, so a
//! restart forgets the database was made anew; and a replay that gives it
//! a record leaves the mark.

use super::super::{Mutation, Package};

/// How a database was first opened, and whether it holds its group's state.
const REOPEN: &str = "src/db/standby/reopen.rs";
/// Where an opening settles the mark of a directory made again.
const SETTLED: &str = "src/db/files/found.rs";
/// The replica's test of a member made anew whose install is held back.
const INSTALLED: &str = "installing::anew::a_member_made_anew_refuses_logins_until_its_state_is_installed";
/// The replica's test of a member made anew given its group's log, and of
/// one made new.
const REPLAYED: &str = "installing::anew::a_member_made_anew_takes_logins_once_it_holds_its_groups_log";
/// The replica's test of a member made anew started again before its
/// state arrives.
const RESTARTED: &str = "installing::anew::a_member_made_anew_started_again_refuses_logins_until_its_state_is_installed";

/// Each mechanism taken away, which its test must then fail.
pub const MADE_ANEW: [Mutation; 7] = [
    Mutation {
        name: "made-anew-unnoted",
        package: Package::Replication,
        breaks: "a member made anew in a directory marked made again takes logins on its empty database, refusing valid users as wrong passwords",
        file: SETTLED,
        original: "        self.note_made_anew(holds_none)",
        replacement: "        self.note_made_anew(false)",
        integration: &[INSTALLED, REPLAYED],
        unit: &[],
    },
    Mutation {
        name: "made-new-noted",
        package: Package::Replication,
        breaks: "a member made new in an empty directory, as a new group's member, refuses every login until it holds a record",
        file: SETTLED,
        original: "        let anew = mode == Mode::Follow && remade::marked(fs, dir)?;",
        replacement: "        let anew = mode == Mode::Follow;",
        integration: &[REPLAYED],
        unit: &[],
    },
    Mutation {
        name: "made-anew-holding",
        package: Package::Replication,
        breaks: "a member made anew refuses logins after it installed its group's state or replayed its group's log",
        file: REOPEN,
        original: "opening.made_anew.load(Ordering::Acquire) && lock_builtin(&st.tx.following).replayed == Lsn(0)",
        replacement: "opening.made_anew.load(Ordering::Acquire)",
        integration: &[INSTALLED, REPLAYED],
        unit: &[],
    },
    Mutation {
        name: "lost-log-logins",
        package: Package::Replication,
        breaks: "a member whose log was lost takes logins on a database holding none of its group's users",
        file: REOPEN,
        original: "            Some(Held::Awaiting) => true,",
        replacement: "            Some(Held::Awaiting) => false,",
        integration: &["installing::lost::a_database_whose_log_was_lost_keeps_its_files_and_takes_the_state"],
        unit: &[],
    },
    Mutation {
        name: "awaiting-unasked",
        package: Package::Server,
        breaks: "a server checks a login against a member made anew, refusing a valid user as a wrong password (28000), which clients take as final",
        file: "src/db/database/service.rs",
        original: "        self.refuse_awaiting_state()?;\n",
        replacement: "",
        integration: &["made_anew::a_member_made_anew_refuses_logins_until_its_state_is_installed"],
        unit: &[],
    },
    Mutation {
        name: "made-anew-unmarked",
        package: Package::Replication,
        breaks: "a member made anew takes the mark out as its catalog is made, so started again before its state arrives it takes logins on its empty database",
        file: SETTLED,
        original: "        if !holds_none {",
        replacement: "        if true {",
        integration: &[RESTARTED, INSTALLED],
        unit: &[],
    },
    Mutation {
        name: "made-anew-held-marked",
        package: Package::Replication,
        breaks: "a member made anew given its group's log keeps its mark, so a restart reads it as one holding no record",
        file: "src/db/standby.rs",
        original: "        self.made_anew_held()?;\n",
        replacement: "",
        integration: &[REPLAYED],
        unit: &[],
    },
];
