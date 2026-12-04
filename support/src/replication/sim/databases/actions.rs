//! The actions the primary's database takes in a run of real databases,
//! at random by their weights.

use turborel::db::Database;

use super::super::Rng;

/// \[EXTENSION\] The user the owner grants USER_ADMIN and
/// REPLICATION_ADMIN at random, and revokes them from (RULES.md D2741,
/// D2951).
pub(super) const ADMIN: &str = "ADMIN";

/// The kinds of action the primary's database takes, by weight. They are
/// insert, update, delete, a statement undone, commit, rollback, a table
/// defined in a transaction, an index, a setting, and a user's limits, how
/// it signs in, its default role, the holders of USER_ADMIN and
/// REPLICATION_ADMIN and the users protected (RULES.md D1485, D2602, D2730,
/// D2741, D2951, D3062), each of the last five rare as a definition is.
const ACTIONS: [(Action, u64); 10] = [
    (Action::Insert, 14),
    (Action::Update, 4),
    (Action::Delete, 2),
    (Action::Undone, 2),
    (Action::Commit, 10),
    (Action::Rollback, 2),
    (Action::Table, 1),
    (Action::Index, 1),
    (Action::Setting, 1),
    (Action::Limits, 1),
];

/// An action of the primary's database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Insert,
    Update,
    Delete,
    Undone,
    Commit,
    Rollback,
    Table,
    Index,
    Setting,
    Limits,
}

/// An action at random, by the weights of `ACTIONS`.
pub(super) fn pick(rng: &mut Rng) -> Action {
    let total: u64 = ACTIONS.iter().map(|&(_, weight)| weight).sum();
    let mut left = rng.below(total);
    for (action, weight) in ACTIONS {
        if left < weight {
            return action;
        }
        left -= weight;
    }
    Action::Insert
}

/// \[EXTENSION\] The owner `owner` grants USER_ADMIN to ADMIN, or revokes
/// it, and turns the log of ADMIN's statements on or off, and ADMIN then
/// creates the user MANAGED, or drops it, each by `key` (RULES.md D2741,
/// D2743, D2980). The owner grants or revokes REPLICATION_ADMIN too, by
/// another bit of `key` (RULES.md D2951). At one key in six the owner then
/// protects MANAGED, and at another protects it no more (RULES.md D3062),
/// so a later drop is refused while it is protected. Each is rare, as a
/// definition is. ADMIN's statement, refused or not, is kept in its log
/// while that is on (D2982). A statement refused, as by ADMIN holding the
/// role no more, MANAGED protected or not yet made, or a primary no longer
/// serving, changes nothing and is in no log. No session stays open, so
/// none ends as its database is opened again.
pub(super) fn manage_users(db: &Database, owner: &str, key: u64) {
    let granting = key % 4 < 2;
    let o = db.session(owner);
    let replication = if key % 8 < 4 { "GRANT REPLICATION_ADMIN TO ADMIN" } else { "REVOKE REPLICATION_ADMIN FROM ADMIN CASCADE" };
    let ran = o.run(if granting { "GRANT USER_ADMIN TO ADMIN" } else { "REVOKE USER_ADMIN FROM ADMIN CASCADE" });
    // Refused, it is rolled back, and nothing of it is logged.
    let _ = if ran.is_ok() { o.commit() } else { o.rollback() };
    let replicated = o.run(replication);
    let _ = if replicated.is_ok() { o.commit() } else { o.rollback() };
    let switch = if key % 6 < 3 { "ALTER USER ADMIN SET STATEMENT LOG ON" } else { "ALTER USER ADMIN SET STATEMENT LOG OFF" };
    let switched = o.run(switch);
    let _ = if switched.is_ok() { o.commit() } else { o.rollback() };
    drop(o);
    let _ = db.session(ADMIN).run(if key.is_multiple_of(2) { "CREATE USER MANAGED CERTIFICATE" } else { "DROP USER MANAGED" });
    if key.is_multiple_of(6) {
        let _ = db.session(owner).run("ALTER USER MANAGED PROTECTED");
    } else if key % 6 == 3 {
        let _ = db.session(owner).run("ALTER USER MANAGED NOT PROTECTED");
    }
}
