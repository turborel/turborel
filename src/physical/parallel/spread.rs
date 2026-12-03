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
//! `d` threads here, `w_i` on member `i`, a morsel costing `c` here and `r`
//! to take back, this node takes what the first `k` members give it while
//! `(w_1 + … + w_k)/c ≤ d/r`, so their threads together are at most
//! `⌊d·c/r⌋`. A
//! member's `w` is EXECUTOR.SPREAD_WORKERS, or else the threads it stated
//! as its link opened, or else as many as here (`parts/asked.rs`). The
//! cost `c` is that of the part's scans, as the
//! planner priced them, zones passed by left out (RULES.md D31). A part
//! whose morsels cost no less to take back than to read gains nothing and
//! is not spread. Nor is one whose threads here read less than a part
//! costs to open on members (`OPENED_MORSELS`), or one with no more morsels
//! than its own threads, which leave a member no morsel to take. And no
//! more threads are asked of members than leave each a morsel, at most the
//! morsels past those of the threads here. The lesser bound is the part's
//! room. Members share it in the order of their numbers, as the part runs
//! on them, each asked for as many threads as it gives while any are left,
//! so the last may give a share and a member of more threads than are left
//! keeps out none after it. The part, as it runs, makes the same walk over
//! the members linked then (`parts/asked.rs`, `shares`), and that walk
//! decides each one's share. With every `w` alike `⌈room/w⌉` members are
//! taken, `⌊d·c / (w·r)⌋` where `w` divides the room. Those asked past the
//! members linked as it is planned are counted as giving as many threads
//! as here.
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
use crate::parts::asked::threads;
use crate::settings::{EXECUTOR_MORSEL_ROWS, EXECUTOR_SPREAD_MEMBERS, EXECUTOR_SPREAD_MORSEL_COST, EXECUTOR_SPREAD_WORKERS};
use crate::storage::cost_of;

/// \[DESIGN\] What a row a member gives back costs to decode, in rows read
/// of a scan, the cost model's unit. The value codec's decoding of a row
/// does the work the row store's decoding of a record does, so it is one.
pub(super) const ROW_RETURNED: f64 = 1.0;

/// \[DESIGN\] What a part costs to open on its members, in morsels given
/// back, each costing EXECUTOR.SPREAD_MORSEL_COST: its fragment sent and
/// every member's answer waited for before a thread here reads. A sweep
/// of morsel sizes over a part reading no row, where the time spread less
/// the time alone is the links' alone, found the links' cost in a straight
/// line with the morsels given, of about seven hundred rows read each, the
/// setting's default, and a part's opening the rest, of about twenty times
/// that. A part whose threads here each read no more is kept here.
pub(super) const OPENED_MORSELS: f64 = 20.0;

/// \[EXTENSION\] (RULES.md D1518) How far a part spreads. It spreads over
/// at most `members` members of its group, asking them `room` threads in
/// all, each member in turn as many as it gives while they last, the last
/// one a share of its own (`parts/asked.rs`, `shares`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spread {
    /// The most members it spreads over, 0 for none.
    pub members: usize,
    /// The threads its members are asked for in all.
    pub room: usize,
}

impl Spread {
    /// A part spread over no member.
    pub const NONE: Spread = Spread { members: 0, room: 0 };
}

/// How far a part whose pipeline is `stream`, reading `rows` rows of its
/// tables on `degree` threads here, spreads over the members of its group.
/// It spreads over none unless EXECUTOR.SPREAD_MEMBERS asks some and a
/// server gave the database its group's members (`Database::set_spreader`).
pub(super) fn members(db: &State, stream: &Plan, (rows, degree): (usize, usize)) -> Spread {
    let asked = asked(db);
    if asked == 0 {
        return Spread::NONE;
    }
    let morsel_rows = db.settings.count(EXECUTOR_MORSEL_ROWS);
    let set = db.settings.count(EXECUTOR_SPREAD_WORKERS);
    let trips = cost_of(db.settings.count(EXECUTOR_SPREAD_MORSEL_COST));
    // [DESIGN] (RULES.md D1584) A read every part of which walks its
    // index's graph whole shares only what the walk gives.
    let walked = if let Plan::Nearest(read) = stream
        && let Some(walk) = walk_of(db, read)
    {
        Some(walked::costs_of(db, (read, walk), (morsel_rows, trips)))
    } else if let Plan::Nearest(read) = stream
        && let Some(round) = super::rounds::round_of(db, read)
    {
        // [DESIGN] (RULES.md D1580) A read in rounds shares the work of
        // its lists, a list a morsel.
        Some(super::rounds::costs_of(db, (read, round), trips))
    } else {
        None
    };
    let (morsels, costs) = walked.unwrap_or_else(|| {
        let morsels = rows.div_ceil(morsel_rows.max(1));
        // [DESIGN] (RULES.md D1579) Each morsel of a nearest read gives back
        // as many rows as it asks at most.
        let piped = if let Plan::Nearest(read) = stream { Some(cost_of(read.first) * cost_of(morsels)) } else { piped(stream) };
        let given = piped.unwrap_or_else(|| cost_of(rows)).max(1.0_f64) * ROW_RETURNED + cost_of(morsels) * trips;
        (morsels, (scanned(stream).unwrap_or_else(|| cost_of(rows)), given, trips * OPENED_MORSELS))
    });
    let linked = db.jobs.spreading().get().map(|s| s.members()).unwrap_or_default();
    let stated: Vec<usize> = linked.iter().take(asked).map(|m| threads(set, m.threads, degree)).collect();
    let room = room(costs, (morsels, degree));
    let members = taken(asked, (&stated, threads(set, None, degree)), room);
    if members == 0 {
        return Spread::NONE;
    }
    Spread { members, room }
}

/// How many of `asked` members share `room` threads, the first giving the
/// threads `stated` and the rest `each`. Each in turn takes as many as it
/// gives while any are left, the last a share, as `shares` asks them.
fn taken(asked: usize, (stated, each): (&[usize], usize), room: usize) -> usize {
    let mut left = room;
    for (k, &w) in stated.iter().enumerate() {
        if left == 0 {
            return k;
        }
        left = left.saturating_sub(w);
    }
    let rest = asked.saturating_sub(stated.len());
    stated.len().saturating_add(rest.min(left.div_ceil(each.max(1))))
}

/// Whether a statement of `db` may spread a part, as EXECUTOR.SPREAD_MEMBERS
/// asks members and a server gave the database its group's members.
pub(super) fn offered(db: &State) -> bool {
    asked(db) > 0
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

/// The threads members may give a part in all, whose morsels cost `read`
/// in all here, `returned` to take back and `opened` to open, of `morsels`
/// morsels on `here` threads here. They are those worth `⌊d·c/r⌋`, and
/// no more than the morsels past those of the threads here. None if its
/// threads here each read no more than the part costs to open.
fn room((read, returned, opened): (f64, f64, f64), (morsels, here): (usize, usize)) -> usize {
    if read <= returned || read <= cost_of(here) * opened {
        return 0;
    }
    let worth = (cost_of(here) * read / returned).floor();
    // Less than one thread is none, where a count of rows is at least one.
    if worth < 1.0_f64 {
        return 0;
    }
    crate::physical::parallel::rows_of(worth).min(morsels.saturating_sub(here))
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
    use super::{asked, members, room, taken};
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
        Box::new(Plan::SeqScan {
            watch: crate::physical::Watch::default(),
            table,
            columns: vec![0],
            rows,
            cost,
            order: vec![],
            backward: false,
            most: None,
            located: false,
        })
    }

    /// `name` set to `n` in `st`.
    fn set(st: &mut State, name: &str, n: i128) {
        st.settings.set(name, Some(&Value::Exact(Decimal::new(n, 0)))).unwrap();
    }

    /// A spreader of no members, which a part only asks is there.
    struct Nobody;

    /// A spreader of two members, each stating its threads as these.
    struct Stating(Option<u32>);

    /// A spreader of members stating these threads, in order.
    struct Each(Vec<Option<u32>>);

    impl Spreader for Each {
        fn members(&self) -> Vec<Member> {
            (1..).zip(&self.0).map(|(id, &threads)| Member { id, threads }).collect()
        }

        fn open(&self, _: Member) -> Result<Box<dyn PartLink>> {
            Err(SqlError::new(Code::Api, "[DESIGN] no member"))
        }
    }

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). A member stating more
    /// threads than are left of a part's room is taken, giving a share of
    /// its threads, and does not keep out the members after it. A part of
    /// 16,000 rows in 80 morsels on one thread here, reading 40,000 and
    /// giving back 13,000, has room for three threads, and a member stating
    /// eight is taken. Giving back 4,000 it has room for ten, and a member
    /// stating eight and one stating four after it are both taken, the
    /// second giving two.
    #[test]
    fn a_member_past_the_room_gives_a_share() {
        let mut st = State::with_builtins(Box::new(MemoryCatalog::default()));
        set(&mut st, "EXECUTOR.SPREAD_MEMBERS", 2);
        set(&mut st, "EXECUTOR.MORSEL_ROWS", 200);
        set(&mut st, "EXECUTOR.SPREAD_MORSEL_COST", 0);
        let both = |est: f64| Plan::Append { left: scan(8_000, 20_000.0_f64), right: scan(8_000, 20_000.0_f64), est };
        st.jobs.spreading().set(Some(Arc::new(Each(vec![Some(8)]))));
        assert_eq!(members(&st, &both(13_000.0_f64), (16_000, 1)).members, 1, "a member of eight in a room of three");
        st.jobs.spreading().set(Some(Arc::new(Each(vec![Some(8), Some(4)]))));
        assert_eq!(members(&st, &both(4_000.0_f64), (16_000, 1)).members, 2, "members of eight and four in a room of ten");
    }

    impl Spreader for Stating {
        fn members(&self) -> Vec<Member> {
            vec![Member { id: 1, threads: self.0 }, Member { id: 2, threads: self.0 }]
        }

        fn open(&self, _: Member) -> Result<Box<dyn PartLink>> {
            Err(SqlError::new(Code::Api, "[DESIGN] no member"))
        }
    }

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

    /// The members of `each` threads apiece a part spreads to of `asked`,
    /// its costs `costs`, of `morsels` morsels on `here` threads here.
    fn alike(asked: usize, costs: (f64, f64, f64), (morsels, here, each): (usize, usize, usize)) -> usize {
        taken(asked, (&[], each), room(costs, (morsels, here)))
    }

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). A part whose morsels
    /// cost what reading them costs to take back is worth no member; one
    /// taking back a tenth of what it reads is worth ten members of as many
    /// threads, and five of twice as many; and of room for 13 threads, the
    /// floor of 13.3, four of four threads, the last asked for one. A part
    /// whose two threads here each read no more than the 14,000 a part
    /// costs to open is worth none, where one reading 40,000, giving back
    /// as little, is worth four hundred, so the opening decides. A part of
    /// no thread here is worth less than one thread, so none.
    #[test]
    fn a_part_is_worth_the_members_its_rows_given_back_leave_room_for() {
        let (read, many) = (1_000_000.0_f64, (usize::MAX, usize::MAX));
        let worth =
            |(cost, returned): (f64, f64), (here, each): (usize, usize)| alike(many.0, (cost, returned, OPENED), (many.1, here, each));
        assert_eq!(worth((read, read), (4, 4)), 0, "no gain");
        assert_eq!(worth((read, 2.0_f64 * read), (4, 4)), 0, "more given back than read");
        assert_eq!(worth((read, 100_000.0_f64), (4, 4)), 10);
        assert_eq!(worth((read, 100_000.0_f64), (4, 8)), 5);
        assert_eq!(worth((read, 300_000.0_f64), (4, 4)), 4, "13 threads, the last member a share");
        assert_eq!(worth((40_000.0_f64, 100.0_f64), (2, 2)), 400, "more than two openings read");
        assert_eq!(worth((20_000.0_f64, 100.0_f64), (2, 2)), 0, "no more than two openings read");
        assert_eq!(worth((read, 100_000.0_f64), (0, 1)), 0, "no thread here, less than one worth");
    }

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). A part spreads, to
    /// one member or more, only if members are asked, its rows given back
    /// cost less than reading them, it is worth a member, and its morsels
    /// leave a morsel past the threads here. Asked two, a part reading
    /// 1,000,000 and giving back 100,000 of 20 morsels on two threads here
    /// and two on each member spreads to two. Each condition made false
    /// alone keeps it home: none asked, as much given back as read, and two
    /// morsels, none past the threads here. A member of eleven times the
    /// threads here is asked for the twenty its room holds, and of three
    /// morsels a member is asked for the one past the threads here.
    #[test]
    fn a_part_spreads_only_as_each_bound_leaves_a_member() {
        let (read, returned) = (1_000_000.0_f64, 100_000.0_f64);
        assert_eq!(alike(2, (read, returned, OPENED), (20, 2, 2)), 2, "every condition holds");
        assert_eq!(alike(0, (read, returned, OPENED), (20, 2, 2)), 0, "none asked");
        assert_eq!(alike(2, (read, read, OPENED), (20, 2, 2)), 0, "as much given back as read");
        assert_eq!(alike(2, (read, returned, OPENED), (2, 2, 2)), 0, "no morsel past the threads here");
        assert_eq!(alike(2, (read, returned, OPENED), (200, 2, 22)), 1, "a member of eleven times the threads, a share");
        assert_eq!(alike(2, (read, returned, OPENED), (3, 2, 2)), 1, "one morsel past the threads here, a share");
    }

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). Members share a
    /// part's room in order, each as many threads as it gives while any are
    /// left, the last a share. Of room for twelve threads, members giving
    /// four and eight are both taken, and of eleven too, the second giving
    /// seven. Of four only the first is taken, as none are left. A first
    /// member of thirteen takes all twelve. Past the members stated, the
    /// rest count as giving the threads here, so a member of eight and two
    /// of four share sixteen, and no more are taken than asked. A room of
    /// none takes none.
    #[test]
    fn members_share_the_room_in_order() {
        assert_eq!(taken(2, (&[4, 8], 1), 12), 2, "both whole");
        assert_eq!(taken(2, (&[4, 8], 1), 11), 2, "the second a share");
        assert_eq!(taken(2, (&[4, 8], 1), 4), 1, "none left for the second");
        assert_eq!(taken(2, (&[13, 1], 1), 12), 1, "the first takes all");
        assert_eq!(taken(3, (&[8], 4), 16), 3, "the rest as the threads here");
        assert_eq!(taken(2, (&[8], 4), 16), 2, "no more than asked");
        assert_eq!(taken(2, (&[4], 1), 0), 0, "no room");
    }

    /// Verifies: [EXTENSION] RULES.md D1518. Of members alike, each giving
    /// `w` threads, ⌈room/w⌉ are taken, no more than asked, and the threads
    /// they are asked for come to min(room, asked·w), never past the room.
    /// With `w` dividing the room that is ⌊d·c/(w·r)⌋ members, as one `w`
    /// counted for all made it.
    #[test]
    fn members_alike_take_the_room_rounded_up() {
        for (asked, w, room) in [(5, 4, 16), (5, 4, 17), (2, 4, 17), (3, 1, 2), (4, 8, 40)] {
            let members = taken(asked, (&[], w), room);
            assert_eq!(members, asked.min(room.div_ceil(w)), "members of {w} in {room}, {asked} asked");
            let threads: usize = crate::parts::asked::shares(room, std::iter::repeat_n(w, members)).iter().sum();
            assert_eq!(threads, room.min(asked * w), "threads of {members} members of {w} in {room}");
        }
    }

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). With
    /// EXECUTOR.SPREAD_WORKERS at 0 a part counts each linked member by the
    /// threads it stated. A part of 16,000 rows in 80 morsels on two
    /// threads here, giving back 100 with its links costing nothing, spreads
    /// to two members stating two threads each, and to one where they state
    /// eighty each, as the first takes all 78 of its room. Stating none they
    /// count as the two here and both are taken, so the statement decides. With the
    /// setting at 2 members stating eighty count as two, so the setting
    /// decides.
    #[test]
    fn a_part_counts_each_member_by_the_threads_it_stated() {
        let mut st = State::with_builtins(Box::new(MemoryCatalog::default()));
        set(&mut st, "EXECUTOR.SPREAD_MEMBERS", 2);
        set(&mut st, "EXECUTOR.MORSEL_ROWS", 200);
        set(&mut st, "EXECUTOR.SPREAD_MORSEL_COST", 0);
        let both = Plan::Append { left: scan(8_000, 20_000.0_f64), right: scan(8_000, 20_000.0_f64), est: 100.0_f64 };
        let stating = |db: &State, threads: Option<u32>| {
            db.jobs.spreading().set(Some(Arc::new(Stating(threads))));
            members(db, &both, (16_000, 2)).members
        };
        assert_eq!(stating(&st, Some(2)), 2, "two threads stated");
        assert_eq!(stating(&st, Some(80)), 1, "eighty threads stated");
        assert_eq!(stating(&st, None), 2, "none stated");
        set(&mut st, "EXECUTOR.SPREAD_WORKERS", 2);
        assert_eq!(stating(&st, Some(80)), 2, "the setting over what they stated");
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
        assert_eq!(members(&st, &both(20_000.0_f64, 100.0_f64), (16_000, 2)).members, 2, "links costing nothing");
        assert_eq!(members(&st, &both(50.0_f64, 200.0_f64), (16_000, 2)).members, 0, "scans priced past their zones");
        assert_eq!(members(&st, &both(8_000.0_f64, 200.0_f64), (16_000, 2)).members, 2, "scans priced whole");
        set(&mut st, "EXECUTOR.SPREAD_MORSEL_COST", 700);
        assert_eq!(members(&st, &both(20_000.0_f64, 100.0_f64), (16_000, 2)).members, 0, "links of 700 rows a morsel");
    }
}
