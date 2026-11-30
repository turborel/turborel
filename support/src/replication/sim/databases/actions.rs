//! The actions the primary's database takes in a run of real databases,
//! at random by their weights.

use super::super::Rng;

/// The kinds of action the primary's database takes, by weight. They are
/// insert, update, delete, a statement undone, commit, rollback, a table
/// defined in a transaction, an index, and a setting.
const ACTIONS: [(Action, u64); 9] = [
    (Action::Insert, 14),
    (Action::Update, 4),
    (Action::Delete, 2),
    (Action::Undone, 2),
    (Action::Commit, 10),
    (Action::Rollback, 2),
    (Action::Table, 1),
    (Action::Index, 1),
    (Action::Setting, 1),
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
