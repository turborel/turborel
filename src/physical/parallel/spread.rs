//! \[EXTENSION\] (RULES.md D1518) Over how many members of its replica
//! group a part's pipeline spreads, as a derivation from its estimates.
//!
//! A morsel a member runs costs the member what it costs here, its rows
//! read and taken through the steps, and costs this node the decoding of
//! the rows it gives back, where a morsel run here costs this node the
//! first. Decoding a row of the value codec is the work of decoding a
//! stored record of the row store, so a row given back costs about what a
//! row read costs (`ROW_RETURNED`). With `d` threads here, `w` on each
//! member, a morsel costing `c` here and its rows `r` to decode, this node
//! takes what `k` members give it while `k·w/c ≤ d/r`, so the most members
//! worth spreading to are `⌊d·c / (w·r)⌋`. A part whose rows given back
//! cost no less than reading them gains nothing and is not spread. Nor is
//! one with no more morsels than its own threads, which leave a member no
//! morsel to take. And no more members are asked than leave each of their
//! threads a morsel.
//!
//! Every member holds every table and partition (RULES.md D57), so a
//! partitioned table's part reads there the partitions its plan admitted
//! here (RULES.md D156) and its rows are those estimated of them. The
//! members a server has linked are counted as the part runs, not as it is
//! planned, so a plan kept while a member is down spreads once it is back.

use super::super::Plan;
use crate::db::State;
use crate::settings::{EXECUTOR_MORSEL_ROWS, EXECUTOR_SPREAD_MEMBERS, EXECUTOR_SPREAD_WORKERS};
use crate::storage::cost_of;

/// \[DESIGN\] What a row a member gives back costs to decode, in rows read
/// of a scan, the cost model's unit. The value codec's decoding of a row
/// does the work the row store's decoding of a record does, so it is one.
const ROW_RETURNED: f64 = 1.0;

/// The most members of its group a part whose pipeline is `stream`,
/// reading `rows` rows of its tables on `degree` threads here, spreads to.
/// It is none unless EXECUTOR.SPREAD_MEMBERS asks some and a server gave
/// the database its group's members (`Database::set_spreader`).
pub(super) fn members(db: &State, stream: &Plan, (rows, degree): (usize, usize)) -> usize {
    let asked = asked(db);
    if asked == 0 {
        return 0;
    }
    let morsels = rows.div_ceil(db.settings.count(EXECUTOR_MORSEL_ROWS).max(1));
    let workers = match db.settings.count(EXECUTOR_SPREAD_WORKERS) {
        0 => degree,
        n => n,
    }
    .max(1);
    // [DESIGN] (RULES.md D1579) Each morsel of a nearest read gives back
    // as many rows as it asks at most.
    let given = if let Plan::Nearest(read) = stream { Some(cost_of(read.first) * cost_of(morsels)) } else { piped(stream) };
    let returned = given.unwrap_or_else(|| cost_of(rows)).max(1.0_f64) * ROW_RETURNED;
    bounded(asked, (cost_of(rows), returned), (morsels, degree, workers))
}

/// The members a part spreads to, of `asked` asked, its morsels costing
/// `read` here and `returned` to decode, of `morsels` morsels on `degree`
/// threads here and `workers` on each member. They are those asked, no
/// more than it is worth, and no more than leave each member's threads a
/// morsel past those of the threads here.
fn bounded(asked: usize, (read, returned): (f64, f64), (morsels, degree, workers): (usize, usize, usize)) -> usize {
    asked.min(worth((read, returned), (degree, workers))).min(morsels.saturating_sub(degree).div_euclid(workers.max(1)))
}

/// The members EXECUTOR.SPREAD_MEMBERS asks, if a server gave the
/// database its group's members, or none.
fn asked(db: &State) -> usize {
    let asked = db.settings.count(EXECUTOR_SPREAD_MEMBERS);
    if asked == 0 || db.jobs.spreading().get().is_none() {
        return 0;
    }
    asked
}

/// The members worth `⌊d·c / (w·r)⌋` of a part whose morsels cost `read`
/// in all here and `returned` to decode, on `d` threads here and `w` on
/// each member.
fn worth((read, returned): (f64, f64), (here, each): (usize, usize)) -> usize {
    if read <= returned {
        return 0;
    }
    crate::physical::parallel::rows_of((cost_of(here) * read / (cost_of(each) * returned)).floor())
}

/// The rows the pipeline of the part `plan` gives, as estimated. They are
/// those of the stream below the operator ending it, if it has one, or
/// its own.
fn piped(plan: &Plan) -> Option<f64> {
    if let Plan::Aggregate { input, .. } | Plan::Distinct { input, .. } | Plan::Sort { input, .. } = plan {
        return input.est();
    }
    if let Plan::Window { window, .. } = plan {
        return window.input.est();
    }
    if let Plan::Filter { input, .. } | Plan::Project { input, .. } = plan
        && ends(input)
    {
        return piped(input);
    }
    if let Plan::SetOp { left, right, .. } = plan {
        return Some(left.est()? + right.est()?);
    }
    if let Plan::Counted(c) = plan {
        return piped(&c.input);
    }
    plan.est()
}

/// Whether `plan` is an operator that ends a pipeline.
fn ends(plan: &Plan) -> bool {
    matches!(plan, Plan::Aggregate { .. } | Plan::Distinct { .. } | Plan::Sort { .. } | Plan::Window { .. } | Plan::SetOp { .. })
}

// Unit tests of the members a part asks and is worth (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{asked, bounded, worth};
    use crate::catalog::MemoryCatalog;
    use crate::db::State;
    use crate::error::{Code, Result, SqlError};
    use crate::parts::{Member, PartLink, Spreader};
    use crate::value::{Decimal, Value};

    /// A spreader of no members, which a part only asks is there.
    struct Nobody;

    impl Spreader for Nobody {
        fn members(&self) -> Vec<Member> {
            Vec::new()
        }

        fn open(&self, _: Member) -> Result<Box<dyn PartLink>> {
            Err(SqlError::new(Code::Api, "[DESIGN] no member"))
        }
    }

    /// Verifies: [EXTENSION] RULES.md D1517 (MC/DC). A part asks the
    /// members EXECUTOR.SPREAD_MEMBERS sets only of a database a server gave
    /// its group's members. With a spreader, the setting at zero asks none
    /// and at two asks two, so the setting decides. At two, taking the
    /// spreader away asks none, so the spreader decides.
    #[test]
    fn a_part_asks_members_only_if_set_and_a_server_gave_them() {
        let mut st = State::with_builtins(Box::new(MemoryCatalog::default()));
        st.jobs.spreading().set(Some(Arc::new(Nobody)));
        assert_eq!(asked(&st), 0, "none set");
        st.settings.set("EXECUTOR.SPREAD_MEMBERS", Some(&Value::Exact(Decimal::new(2, 0)))).unwrap();
        assert_eq!(asked(&st), 2, "two set and a spreader");
        st.jobs.spreading().set(None);
        assert_eq!(asked(&st), 0, "no spreader");
    }

    /// Verifies: [EXTENSION] RULES.md D1518. A part whose rows given back
    /// cost what reading them costs is worth no member; one keeping a
    /// tenth of what it reads is worth ten members of as many threads, and
    /// five of twice as many; and the floor is taken.
    #[test]
    fn a_part_is_worth_the_members_its_rows_given_back_leave_room_for() {
        assert_eq!(worth((1_000.0_f64, 1_000.0_f64), (4_usize, 4_usize)), 0, "no gain");
        assert_eq!(worth((1_000.0_f64, 2_000.0_f64), (4_usize, 4_usize)), 0, "more given back than read");
        assert_eq!(worth((1_000.0_f64, 100.0_f64), (4_usize, 4_usize)), 10);
        assert_eq!(worth((1_000.0_f64, 100.0_f64), (4_usize, 8_usize)), 5);
        assert_eq!(worth((1_000.0_f64, 300.0_f64), (4_usize, 4_usize)), 3, "the floor of 3.3");
    }

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). A part spreads, to
    /// one member or more, only if members are asked, its rows given back
    /// cost less than reading them, it is worth a member, and its morsels
    /// leave a member's threads one past the threads here. Asked two, a
    /// part reading 1,000 and giving back 100 of 20 morsels on two threads
    /// here and two on each member spreads to two. Each condition made false
    /// alone keeps it home: none asked, as much given back as read, a member
    /// not worth it as each has eleven times the threads here, and three
    /// morsels, one past the threads here and too few for a member's two.
    #[test]
    fn a_part_spreads_only_as_each_bound_leaves_a_member() {
        let (read, returned) = (1_000.0_f64, 100.0_f64);
        assert_eq!(bounded(2, (read, returned), (20, 2, 2)), 2, "every condition holds");
        assert_eq!(bounded(0, (read, returned), (20, 2, 2)), 0, "none asked");
        assert_eq!(bounded(2, (read, read), (20, 2, 2)), 0, "as much given back as read");
        assert_eq!(bounded(2, (read, returned), (200, 2, 22)), 0, "not worth a member of eleven times the threads");
        assert_eq!(bounded(2, (read, returned), (3, 2, 2)), 0, "too few morsels for a member's threads");
    }
}
