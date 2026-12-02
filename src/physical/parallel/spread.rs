//! \[EXTENSION\] (RULES.md D1518) Over how many members of its replica
//! group a part's pipeline spreads, as a derivation from its estimates.
//!
//! A morsel a member runs costs the member what it costs here, its rows
//! read and taken through the steps, and costs this node the decoding of
//! the rows it gives back, where a morsel run here costs this node the
//! first. Decoding a row of the value codec is the work of decoding a
//! stored record of the row store, so a row given back costs about what a
//! row read costs (`ROW_RETURNED`). A morsel given back costs besides
//! the round trips of its link, whatever it reads
//! (EXECUTOR.SPREAD_MORSEL_COST). With
//! `d` threads here, `w` on each member, a morsel costing `c` here and `r`
//! to take back, this node takes what `k` members give it while
//! `k·w/c ≤ d/r`, so the most members worth spreading to are
//! `⌊d·c / (w·r)⌋`. The cost `c` is that of the part's scans, as the
//! planner priced them, zones passed by left out (RULES.md D31). A part
//! whose morsels cost no less to take back than to read gains nothing and
//! is not spread. Nor is one whose threads here read less than a part
//! costs to open on members (`OPENED_MORSELS`), or one with no more morsels
//! than its own threads, which leave a member no morsel to take. And no
//! more members are asked than leave each of their threads a morsel.
//!
//! Every member holds every table and partition (RULES.md D57), so a
//! partitioned table's part reads there the partitions its plan admitted
//! here (RULES.md D156) and its rows are those estimated of them. The
//! members a server has linked are counted as the part runs, not as it is
//! planned, so a plan kept while a member is down spreads once it is back.

mod walked;

pub(super) use walked::walk_of;

use super::super::Plan;
use crate::db::State;
use crate::settings::{EXECUTOR_MORSEL_ROWS, EXECUTOR_SPREAD_MEMBERS, EXECUTOR_SPREAD_MORSEL_COST, EXECUTOR_SPREAD_WORKERS};
use crate::storage::cost_of;

/// \[DESIGN\] What a row a member gives back costs to decode, in rows read
/// of a scan, the cost model's unit. The value codec's decoding of a row
/// does the work the row store's decoding of a record does, so it is one.
const ROW_RETURNED: f64 = 1.0;

/// \[DESIGN\] What a part costs to open on its members, in morsels given
/// back, each costing EXECUTOR.SPREAD_MORSEL_COST: its fragment sent and
/// every member's answer waited for before a thread here reads. A sweep
/// of morsel sizes over a part reading no row, where the time spread less
/// the time alone is the links' alone, found the links' cost in a straight
/// line with the morsels given, of about seven hundred rows read each, the
/// setting's default, and a part's opening the rest, of about twenty times
/// that. A part whose threads here each read no more is kept here.
const OPENED_MORSELS: f64 = 20.0;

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
    let trips = cost_of(db.settings.count(EXECUTOR_SPREAD_MORSEL_COST));
    // [DESIGN] (RULES.md D1584) A read every part of which walks its
    // index's graph whole shares only what the walk gives.
    if let Plan::Nearest(read) = stream
        && let Some(walk) = walk_of(db, read)
    {
        let morsel_rows = db.settings.count(EXECUTOR_MORSEL_ROWS);
        return walked::members(db, (read, walk), (asked, morsel_rows, trips), (degree, workers));
    }
    // [DESIGN] (RULES.md D1579) Each morsel of a nearest read gives back
    // as many rows as it asks at most.
    let piped = if let Plan::Nearest(read) = stream { Some(cost_of(read.first) * cost_of(morsels)) } else { piped(stream) };
    let given = piped.unwrap_or_else(|| cost_of(rows)).max(1.0_f64) * ROW_RETURNED + cost_of(morsels) * trips;
    let read = scanned(stream).unwrap_or_else(|| cost_of(rows));
    bounded(asked, (read, given, trips * OPENED_MORSELS), (morsels, degree, workers))
}

/// The members a part spreads to, of `asked` asked, its morsels costing
/// what it reads here, what it takes back and what it costs to open
/// (`costs`), of `morsels` morsels on `degree`
/// threads here and `workers` on each member. They are those asked, no
/// more than it is worth, and no more than leave each member's threads a
/// morsel past those of the threads here.
fn bounded(asked: usize, costs: (f64, f64, f64), (morsels, degree, workers): (usize, usize, usize)) -> usize {
    asked.min(worth(costs, (degree, workers))).min(morsels.saturating_sub(degree).div_euclid(workers.max(1)))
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
/// in all here and `returned` to take back, on `d` threads here and `w`
/// on each member. None if its threads here each read no more than the
/// part costs to open.
fn worth((read, returned, opened): (f64, f64, f64), (here, each): (usize, usize)) -> usize {
    if read <= returned || read <= cost_of(here) * opened {
        return 0;
    }
    let worth = (cost_of(here) * read / (cost_of(each) * returned)).floor();
    // Less than one member is none, where a count of rows is at least one.
    if worth < 1.0_f64 {
        return 0;
    }
    crate::physical::parallel::rows_of(worth)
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

/// What the scans of the stream `plan` cost, as the planner priced them,
/// the zones and chunks they pass by left out (`TableStorage::scan_share`),
/// and an index's entries and the rows fetched by them (RULES.md D1570).
/// None if one of them is neither, whose rows the part's own estimate
/// counts.
fn scanned(plan: &Plan) -> Option<f64> {
    match plan {
        Plan::SeqScan { cost, .. } | Plan::IndexScan { cost, .. } => Some(*cost),
        Plan::Filter { input, .. }
        | Plan::Project { input, .. }
        | Plan::Aggregate { input, .. }
        | Plan::Distinct { input, .. }
        | Plan::Sort { input, .. }
        | Plan::HashJoin { left: input, .. }
        | Plan::OuterJoin { left: input, .. } => scanned(input),
        Plan::Window { window, .. } => scanned(&window.input),
        // [DESIGN] (RULES.md D1605) A lateral step runs its query, at what
        // it was priced, for each row of its input.
        Plan::Unnest(u) => Some(scanned(&u.input)? + u.input.est()? * u.lateral.as_ref()?.cost),
        Plan::Counted(c) => scanned(&c.input),
        Plan::SemiJoin(s) => scanned(&s.left),
        Plan::SetOp { left, right, .. } | Plan::Append { left, right, .. } => Some(scanned(left)? + scanned(right)?),
        Plan::Nearest(_)
        | Plan::Product { .. }
        | Plan::IndexJoin { .. }
        | Plan::MergeJoin(_)
        | Plan::RangeJoin(_)
        | Plan::MarkJoin(_)
        | Plan::System { .. }
        | Plan::Values { .. }
        | Plan::MergeAppend { .. }
        | Plan::Limit { .. }
        | Plan::Recursive { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Recognize { .. }
        | Plan::Polymorphic(_)
        | Plan::Parallel(_)
        | Plan::Transfer(_)
        | Plan::Shared(_) => None,
    }
}

/// Whether `plan` is an operator that ends a pipeline.
fn ends(plan: &Plan) -> bool {
    matches!(plan, Plan::Aggregate { .. } | Plan::Distinct { .. } | Plan::Sort { .. } | Plan::Window { .. } | Plan::SetOp { .. })
}

// Unit tests of the members a part asks and is worth (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::super::Plan;
    use super::{asked, bounded, members, worth};
    use crate::catalog::QualifiedName;

    /// A part's opening, as the default EXECUTOR.SPREAD_MORSEL_COST makes it.
    const OPENED: f64 = 14_000.0_f64;
    use crate::catalog::MemoryCatalog;
    use crate::db::State;
    use crate::error::{Code, Result, SqlError};
    use crate::parts::{Member, PartLink, Spreader};
    use crate::value::{Decimal, Value};

    /// A scan of `rows` rows priced `cost`.
    fn scan(rows: usize, cost: f64) -> Box<Plan> {
        let table = QualifiedName { auth: "A".into(), ident: "T".into() };
        Box::new(Plan::SeqScan { table, columns: vec![0], rows, cost, order: vec![], backward: false, most: None, located: false })
    }

    /// `name` set to `n` in `st`.
    fn set(st: &mut State, name: &str, n: i128) {
        st.settings.set(name, Some(&Value::Exact(Decimal::new(n, 0)))).unwrap();
    }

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

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). A part whose morsels
    /// cost what reading them costs to take back is worth no member; one
    /// taking back a tenth of what it reads is worth ten members of as many
    /// threads, and five of twice as many; and the floor is taken. A part
    /// whose two threads here each read no more than the 14,000 a part
    /// costs to open is worth none, where one reading 40,000, giving back
    /// as little, is worth four hundred, so the opening decides.
    #[test]
    fn a_part_is_worth_the_members_its_rows_given_back_leave_room_for() {
        let read = 1_000_000.0_f64;
        assert_eq!(worth((read, read, OPENED), (4_usize, 4_usize)), 0, "no gain");
        assert_eq!(worth((read, 2.0_f64 * read, OPENED), (4_usize, 4_usize)), 0, "more given back than read");
        assert_eq!(worth((read, 100_000.0_f64, OPENED), (4_usize, 4_usize)), 10);
        assert_eq!(worth((read, 100_000.0_f64, OPENED), (4_usize, 8_usize)), 5);
        assert_eq!(worth((read, 300_000.0_f64, OPENED), (4_usize, 4_usize)), 3, "the floor of 3.3");
        assert_eq!(worth((40_000.0_f64, 100.0_f64, OPENED), (2_usize, 2_usize)), 400, "more than two openings read");
        assert_eq!(worth((20_000.0_f64, 100.0_f64, OPENED), (2_usize, 2_usize)), 0, "no more than two openings read");
    }

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). A part spreads, to
    /// one member or more, only if members are asked, its rows given back
    /// cost less than reading them, it is worth a member, and its morsels
    /// leave a member's threads one past the threads here. Asked two, a
    /// part reading 1,000,000 and giving back 100,000 of 20 morsels on two
    /// threads here and two on each member spreads to two. Each condition made false
    /// alone keeps it home: none asked, as much given back as read, a member
    /// not worth it as each has eleven times the threads here, and three
    /// morsels, one past the threads here and too few for a member's two.
    #[test]
    fn a_part_spreads_only_as_each_bound_leaves_a_member() {
        let (read, returned) = (1_000_000.0_f64, 100_000.0_f64);
        assert_eq!(bounded(2, (read, returned, OPENED), (20, 2, 2)), 2, "every condition holds");
        assert_eq!(bounded(0, (read, returned, OPENED), (20, 2, 2)), 0, "none asked");
        assert_eq!(bounded(2, (read, read, OPENED), (20, 2, 2)), 0, "as much given back as read");
        assert_eq!(bounded(2, (read, returned, OPENED), (200, 2, 22)), 0, "not worth a member of eleven times the threads");
        assert_eq!(bounded(2, (read, returned, OPENED), (3, 2, 2)), 0, "too few morsels for a member's threads");
    }

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). A part's rows read
    /// are its scans' as priced, and its rows given back count each
    /// morsel's links. Two scans of 8,000 rows priced 20,000 each, giving
    /// back 100 in 80 morsels on two threads, spread to the two members
    /// asked with the links costing nothing, and to none at 700 rows a
    /// morsel, so the links decide. Priced 50 each, the zones passing most
    /// rows by, giving back 200, they spread to none, where the rows their
    /// tables hold would spread, so the scans' price decides.
    #[test]
    fn a_part_weighs_its_scans_as_priced_and_its_links() {
        let mut st = State::with_builtins(Box::new(MemoryCatalog::default()));
        st.jobs.spreading().set(Some(Arc::new(Nobody)));
        set(&mut st, "EXECUTOR.SPREAD_MEMBERS", 2);
        set(&mut st, "EXECUTOR.MORSEL_ROWS", 200);
        let both = |cost: f64, est: f64| Plan::Append { left: scan(8_000, cost), right: scan(8_000, cost), est };
        set(&mut st, "EXECUTOR.SPREAD_MORSEL_COST", 0);
        assert_eq!(members(&st, &both(20_000.0_f64, 100.0_f64), (16_000, 2)), 2, "links costing nothing");
        assert_eq!(members(&st, &both(50.0_f64, 200.0_f64), (16_000, 2)), 0, "scans priced past their zones");
        assert_eq!(members(&st, &both(8_000.0_f64, 200.0_f64), (16_000, 2)), 2, "scans priced whole");
        set(&mut st, "EXECUTOR.SPREAD_MORSEL_COST", 700);
        assert_eq!(members(&st, &both(20_000.0_f64, 100.0_f64), (16_000, 2)), 0, "links of 700 rows a morsel");
    }
}
