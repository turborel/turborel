//! \[EXTENSION\] The database a session naming no range and no database
//! enters on a compute node or follower (RULES.md D4260, D4261).
//!
//! Before a node served several ranges its own database was its one range,
//! so a client naming nothing reached the range. The node's own database
//! now holds no range (RULES.md D4120), and a client naming nothing must
//! still reach its range, as a client behind a proxy that adds nothing to
//! its Hello does. So such a session enters the node's default range, the
//! one CLUSTER.DEFAULT_RANGE names, or the only range CLUSTER.RANGES names
//! when it names none. A node of several ranges and no default refuses it
//! with SQLSTATE 08T05, naming the ranges it serves, rather than let it
//! sign in to a database that holds none of its data. An operator enters
//! the node's own database by naming the database NODE.

use std::sync::{Arc, PoisonError};

use turborel::db::Database;
use turborel::error::{Code, Result, SqlError, SqlState};

use super::{Ranged, range_database};
use crate::cluster::kept_ranges;
use crate::databases::{Entering, folded_name};
use crate::settings::{self, cluster::DEFAULT_RANGE};

/// \[EXTENSION\] The name a Hello gives the node's own database on a
/// compute node or follower, which serves its ranges beside it (RULES.md
/// D4261).
pub const NODE_DATABASE: &str = "NODE";

/// \[EXTENSION\] The range a session naming no range and no database
/// enters on `home`'s node: the one CLUSTER.DEFAULT_RANGE names, or else
/// the only range CLUSTER.RANGES names, none if it names several (RULES.md
/// D4260).
///
/// # Errors
///
/// SQLCODE -910 if CLUSTER.RANGES names something not a range.
pub fn default_range(home: &Database) -> Result<Option<u64>> {
    let named = u64::try_from(settings::count(home, DEFAULT_RANGE)).unwrap_or(u64::MAX);
    if named > 0 {
        return Ok(Some(named));
    }
    match kept_ranges(home)?.as_slice() {
        [only] => Ok(Some(*only)),
        [] | [_, _, ..] => Ok(None),
    }
}

/// \[EXTENSION\] Refuses CLUSTER.DEFAULT_RANGE of `home` naming a range
/// not among `ranges`, those the node starts with (RULES.md D4260).
///
/// # Errors
///
/// SQLCODE -910 if it names one CLUSTER.RANGES does not.
pub fn default_fits(home: &Database, ranges: &[u64]) -> Result<()> {
    let named = u64::try_from(settings::count(home, DEFAULT_RANGE)).unwrap_or(u64::MAX);
    if named == 0 || ranges.contains(&named) {
        return Ok(());
    }
    let msg = format!("[EXTENSION] RULES.md D4260: {DEFAULT_RANGE} names range {named}, which CLUSTER.RANGES does not name");
    Err(SqlError::new(Code::Api, msg))
}

/// What tells the database a Hello naming no range enters on the node of
/// `ranged`, as the module says. Once the node is gone a Hello enters what
/// it names.
pub(super) fn entering(ranged: &Arc<Ranged>) -> Entering {
    let ranged = Arc::downgrade(ranged);
    Arc::new(move |named: Option<&str>| match ranged.upgrade() {
        Some(ranged) => ranged.entered(named),
        None => Ok(named.map(str::to_owned)),
    })
}

impl Ranged {
    /// The database a Hello naming no range and naming `named` enters:
    /// the default range's if it names none, the node's own, none, if it
    /// names NODE, else the one it names.
    fn entered(&self, named: Option<&str>) -> Result<Option<String>> {
        let Some(name) = named else { return self.unnamed().map(Some) };
        if folded_name(name).is_ok_and(|folded| folded == NODE_DATABASE) {
            return Ok(None);
        }
        Ok(Some(name.to_owned()))
    }

    /// The database of the node's default range, which a Hello naming
    /// nothing enters.
    ///
    /// # Errors
    ///
    /// SQLCODE -919: SQLSTATE 08T05 naming the ranges served if the node
    /// has no default range; 08004 if it does not serve that range now.
    fn unnamed(&self) -> Result<String> {
        let held: Vec<u64> = self.held.lock().unwrap_or_else(PoisonError::into_inner).keys().copied().collect();
        let Some(range) = default_range(&self.home)? else {
            let served: Vec<String> = held.iter().map(u64::to_string).collect();
            let msg = format!(
                "[EXTENSION] RULES.md D4261: the node serves the ranges {} and no default range, so name a range, the database of one, \
                 RANGE_ and its number, or the node's own database {NODE_DATABASE}",
                served.join(", ")
            );
            return Err(SqlError::new(Code::Connection, msg).with_state(SqlState::RANGE_NOT_NAMED));
        };
        if !held.contains(&range) {
            let msg = format!("[EXTENSION] RULES.md D4260: the node's default range {range} is not served here now");
            return Err(SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_REJECTED));
        }
        Ok(range_database(range))
    }
}
