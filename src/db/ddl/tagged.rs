//! \[EXTENSION\] The span tags of the tables a definition made, logged with
//! its record and given back as it is made again (RULES.md D4234). A
//! table's tag is drawn by its node's ranger, or given by the coordinator
//! that ran the definition on every range, and neither is there when the
//! definition is made again from the log, by recovery, by a standby or
//! for a branch kept again. So the record keeps the tag of each spanning
//! table it made, and the database is given them before the definition
//! is made again, which then takes them and draws none.

use super::super::State;
use crate::catalog::{Catalog, QualifiedName};
use crate::log::record::Change;

/// The span tag of each spanning table `after` holds that `before` does
/// not, or holds with another tag.
fn made(before: &dyn Catalog, after: &dyn Catalog) -> Vec<(QualifiedName, u64)> {
    let tables = after.tables();
    let new = tables.iter().filter(|t| t.span != 0 && before.table(&t.name).is_none_or(|b| b.span != t.span));
    new.map(|t| (t.name.clone(), t.span)).collect()
}

/// `change`, a definition that made `after` of `before`, with the tags of
/// the spanning tables it made.
pub(in crate::db) fn with_made(mut change: Change, before: &dyn Catalog, after: &dyn Catalog) -> Change {
    if let Change::Schema { tags, .. } | Change::Defined { tags, .. } | Change::AlterTable { tags, .. } = &mut change {
        *tags = made(before, after);
    }
    change
}

impl State {
    /// Gives the tables `change`, a definition logged, made the tags it
    /// logged of them, so made again they take those.
    pub(in crate::db) fn give_tags(&self, change: &Change) {
        if let Change::Schema { tags, .. } | Change::Defined { tags, .. } | Change::AlterTable { tags, .. } = change
            && !tags.is_empty()
        {
            self.jobs.ranging().give(tags.clone());
        }
    }
}
