//! Unit tests of the parts a plan runs in parallel (RULES.md R-TEST-1).

use std::sync::Arc;

use super::*;
use crate::value::{Decimal, Value};

/// Verifies: [DESIGN] RULES.md D1128. A plan reads its input whole
/// before its first row if it is a grouping or DISTINCT not streamed,
/// or a sort, under any projections and filters; a streamed grouping
/// or DISTINCT, or a projection of rows as they come, does not, so a
/// run that stops at its first rows keeps it as it is.
#[test]
fn a_plan_reads_whole_first_under_a_grouping_a_distinct_or_a_sort() {
    let values = || Box::new(Plan::Values { rows: Vec::new(), detail: String::new() });
    let distinct = |streamed: bool| Plan::Distinct { input: values(), est: 0.0_f64, streamed };
    let project = |input: Plan| Plan::Project { exprs: Vec::new(), detail: String::new(), input: Box::new(input) };
    let filter = |input: Plan| {
        let cond = Cond::Const(crate::logical::Truth::True);
        Plan::Filter { cond, detail: String::new(), est: 0.0_f64, of_read: false, input: Box::new(input) }
    };
    let aggregate = |streamed: bool| {
        let (groups, collations, aggs, seeds) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        Plan::Aggregate { groups, collations, aggs, seeds, detail: String::new(), input: values(), est: 0.0_f64, streamed, first: None }
    };
    assert!(whole_first(&distinct(false), 0));
    assert!(!whole_first(&distinct(true), 0), "streamed, it gives rows as it reads them");
    assert!(whole_first(&aggregate(false), 0));
    assert!(!whole_first(&aggregate(true), 0), "streamed, it gives groups as it reads them");
    assert!(whole_first(
        &Plan::Sort { watch: crate::physical::Watch::default(), keys: Vec::new(), detail: String::new(), input: values(), most: None },
        0
    ));
    assert!(whole_first(&project(filter(distinct(false))), 0), "under a projection and a filter");
    assert!(!whole_first(&project(*values()), 0), "a projection of rows as they come");
    assert!(!whole_first(&project(distinct(false)), MAX_DEPTH), "past the depth walked, none is found");
    // A run that stops at its first rows keeps such a plan as it is.
    let db = crate::db::Database::new();
    let state = db.snapshot().unwrap();
    assert!(matches!(parallel_run((&state, &Seen::default()), project(*values()), false), Plan::Project { .. }));
}

/// Verifies: [DESIGN] RULES.md D1166. An estimate past what a `u32`
/// holds is its own ceiling as a count, the most a count holds only
/// of one reaching it, never of any past 2^32.
#[test]
fn an_estimate_past_a_u32_is_counted_as_itself() {
    assert_eq!(rows_of(4_294_967_295.5_f64), 4_294_967_296);
    assert_eq!(rows_of(5.0e9_f64), 5_000_000_000);
    assert_eq!(rows_of(1.0e18_f64), 1_000_000_000_000_000_000);
    assert_eq!(rows_of(1.0e19_f64), usize::MAX >> 1_u32);
    assert_eq!(rows_of(f64::INFINITY), usize::MAX >> 1_u32);
    assert_eq!(rows_of(f64::NAN), 1);
}

/// An aggregation by `groups` of `input`, computing `aggs`, of
/// `seeds`, streamed or not.
fn grouping(groups: Vec<usize>, (aggs, seeds): (Vec<AggCall>, Vec<Vec<Value>>), input: Plan, streamed: bool) -> Plan {
    let (collations, detail, input, est) = (Vec::new(), String::new(), Box::new(input), 0.0_f64);
    Plan::Aggregate { groups, collations, aggs, seeds, detail, input, est, streamed, first: None }
}

/// COUNT of column 0, DISTINCT or not.
fn count(distinct: bool) -> AggCall {
    called("COUNT", distinct)
}

/// The set function `name` of column 0, DISTINCT or not.
fn called(name: &str, distinct: bool) -> AggCall {
    let func = crate::functions::Registry::with_set_functions().aggregate(name).unwrap();
    let result = func.0.result_type(None).unwrap_or(crate::value::DataType::Boolean);
    AggCall { func, arg: Some(Expr::Column(0)), distinct, result, filter: None, distribution: None, label: name.to_owned() }
}

/// Verifies: [DESIGN] RULES.md D1113. A grouping over another is a
/// pair a part holds whole if it groups by some of the first's
/// grouping columns and no others, an analyzed plan's count between
/// them or none; not of no grouping column unless it counts alone, of a
/// column past the first's grouping columns, of groups of empty
/// grouping sets of either, of a first streamed, of a DISTINCT set
/// function in the second, or of the first's states that do not merge.
#[test]
fn a_grouping_over_one_holding_its_columns_is_a_pair() {
    let values = || Plan::Values { rows: Vec::new(), detail: String::new() };
    let none = || (Vec::new(), Vec::new());
    let first = |seeds: Vec<Vec<Value>>, streamed: bool| grouping(vec![0, 1], (Vec::new(), seeds), values(), streamed);
    let pair = |groups: Vec<usize>, aggs: Vec<AggCall>, input: Plan| grouping(groups, (aggs, Vec::new()), input, false);
    assert!(first_level(&pair(vec![0], vec![count(false)], first(Vec::new(), false))).is_some());
    assert!(first_level(&pair(vec![1, 0], Vec::new(), first(Vec::new(), false))).is_some(), "of every column, in any order");
    let count_node = Arc::new(NodeCount::default());
    let counted = Plan::Counted(Box::new(crate::physical::Counted { count: count_node, input: first(Vec::new(), false) }));
    assert!(first_level(&pair(vec![0], Vec::new(), counted)).is_some(), "an analyzed plan's count between");
    let max = || vec![called("MAX", false)];
    assert!(first_level(&pair(Vec::new(), max(), first(Vec::new(), false))).is_none(), "of no grouping column, of MAX");
    assert!(first_level(&pair(vec![2], max(), first(Vec::new(), false))).is_none(), "of a set function's column, of MAX");
    assert!(first_level(&pair(vec![0], Vec::new(), first(vec![vec![Value::Null, Value::Null]], false))).is_none(), "of seeds");
    assert!(first_level(&grouping(vec![0], (Vec::new(), vec![vec![Value::Null]]), first(Vec::new(), false), false)).is_none());
    assert!(first_level(&pair(vec![0], Vec::new(), first(Vec::new(), true))).is_none(), "of a first streamed");
    assert!(first_level(&grouping(vec![0], none(), first(Vec::new(), false), true)).is_none(), "of a second streamed");
    assert!(first_level(&pair(vec![0], vec![count(true)], first(Vec::new(), false))).is_none(), "of DISTINCT in the second");
    let unmerged = grouping(vec![0, 1], (vec![count(true)], Vec::new()), values(), false);
    assert!(first_level(&pair(vec![0], Vec::new(), unmerged)).is_none(), "of the first's states that do not merge");
    assert!(first_level(&first(Vec::new(), false)).is_none(), "of a grouping over no grouping");
}

/// A grouping by `groups` under `collations` of `input`, counting rows if
/// `counts`.
fn collated(groups: Vec<usize>, collations: Vec<Option<CollationRef>>, input: Plan, counts: bool) -> Plan {
    let aggs = if counts { vec![count(false)] } else { Vec::new() };
    let mut plan = grouping(groups, (aggs, Vec::new()), input, false);
    if let Plan::Aggregate { collations: by, .. } = &mut plan {
        *by = collations;
    }
    plan
}

/// A collation of NO PAD that orders strings as their octets do.
fn octets() -> CollationRef {
    crate::value::collation::unpadded_scalar()
}

/// A collation whose key is not the text, one that folds case.
fn folded() -> CollationRef {
    use crate::value::collation::{CASE_INSENSITIVE, builtin, default_pad};
    let collation = builtin().into_iter().find(|c| c.name() == CASE_INSENSITIVE).unwrap();
    CollationRef { collation, pad: default_pad(CASE_INSENSITIVE) }
}

/// A grouping by `groups` under `of` over one by two columns under `by`.
fn pair_under(groups: Vec<usize>, of: Vec<Option<CollationRef>>, by: Vec<Option<CollationRef>>) -> Plan {
    let values = Plan::Values { rows: Vec::new(), detail: String::new() };
    collated(groups, of, collated(vec![0, 1], by, values, false), false)
}

/// Verifies: [DESIGN] [ISO/IEC 9075-2:2023 §4.3.2] RULES.md D1184. A pair
/// under collations is one a part holds whole if each column of either
/// grouping is by none or by one of NO PAD that orders strings as their
/// octets do, and each column of the second is by the same as the first's
/// column it is, whichever place it has in the second's key.
#[test]
fn a_pair_under_collations_of_octets_alike_is_a_pair() {
    assert!(first_level(&pair_under(vec![0], vec![None], vec![None, None])).is_some(), "of none named");
    assert!(first_level(&pair_under(vec![0], vec![Some(octets())], vec![Some(octets()), None])).is_some(), "of octets, of both");
    assert!(
        first_level(&pair_under(vec![1, 0], vec![Some(octets()), None], vec![None, Some(octets())])).is_some(),
        "each by its own column's"
    );
    assert!(first_level(&pair_under(vec![0], Vec::new(), vec![None, Some(octets())])).is_some(), "the first's other column unpadded");
}

/// Verifies: [DESIGN] [ISO/IEC 9075-2:2023 §4.3.2] RULES.md D1184. A pair
/// is none a part holds whole under any other collation, in the second or
/// in the first, even at a column the second does not group by; nor if
/// the second groups a column unpadded and the first padded, or the other
/// way round, or each by the other column's.
#[test]
fn a_pair_under_another_collation_or_keyed_apart_is_no_pair() {
    assert!(first_level(&pair_under(vec![0], vec![Some(folded())], vec![Some(folded()), None])).is_none(), "of another collation, of both");
    assert!(first_level(&pair_under(vec![0], Vec::new(), vec![None, Some(folded())])).is_none(), "of another in the first's other column");
    assert!(first_level(&pair_under(vec![0], vec![Some(folded())], Vec::new())).is_none(), "of another in the second alone");
    assert!(first_level(&pair_under(vec![0], vec![Some(octets())], vec![None, None])).is_none(), "unpadded over padded");
    assert!(first_level(&pair_under(vec![0], vec![None], vec![Some(octets()), None])).is_none(), "padded over unpadded");
    assert!(
        first_level(&pair_under(vec![1, 0], vec![Some(octets()), None], vec![Some(octets()), None])).is_none(),
        "by the other column's"
    );
}

/// Verifies: [DESIGN] RULES.md D1184, D1133. A second grouping crossing
/// the first's partitions is merged by its own keys, whatever the first's
/// partitions are split by, so it is by none or by a collation of octets
/// over a first by either, alike or not; and by no other collation, nor
/// over one.
#[test]
fn a_pair_crossing_the_partitions_is_by_octets_or_none() {
    let values = || Plan::Values { rows: Vec::new(), detail: String::new() };
    let crossing = |of: Vec<Option<CollationRef>>, by: Vec<Option<CollationRef>>| {
        collated(vec![2], of, collated(vec![0, 1], by, values(), true), true)
    };
    assert!(crosses(&crossing(Vec::new(), Vec::new())));
    assert!(first_level(&crossing(vec![Some(octets())], vec![None, None])).is_some(), "unpadded over padded");
    assert!(first_level(&crossing(vec![None], vec![Some(octets()), None])).is_some(), "padded over unpadded");
    assert!(first_level(&crossing(vec![Some(folded())], Vec::new())).is_none(), "of another collation");
    assert!(first_level(&crossing(Vec::new(), vec![Some(folded())])).is_none(), "over another collation");
}

/// Verifies: [DESIGN] RULES.md D1133. A grouping over another crosses
/// the first's partitions, as a pair a part holds, if it counts alone
/// and groups by a column past the first's grouping columns or over a
/// projection between them, or groups by no column (RULES.md D1219); not
/// of another set function, grouped or not, nor of seeds; one by the
/// first's grouping columns does not cross.
#[test]
fn a_count_over_a_set_function_s_column_crosses_the_partitions() {
    let values = || Plan::Values { rows: Vec::new(), detail: String::new() };
    let first = || grouping(vec![0, 1], (vec![count(false)], Vec::new()), values(), false);
    let pair = |groups: Vec<usize>, aggs: Vec<AggCall>, input: Plan| grouping(groups, (aggs, Vec::new()), input, false);
    let projected =
        |input: Plan| Plan::Project { exprs: vec![Expr::Column(2), Expr::Column(0)], detail: String::new(), input: Box::new(input) };
    let crossing = pair(vec![2], vec![count(false)], first());
    assert!(crosses(&crossing) && first_level(&crossing).is_some(), "by the first's count");
    let over = pair(vec![0], vec![count(false)], projected(first()));
    assert!(crosses(&over) && first_level(&over).is_some(), "over a projection");
    assert!(!crosses(&pair(vec![2], vec![called("SUM", false)], first())), "of SUM");
    let one = pair(Vec::new(), vec![count(false)], first());
    assert!(crosses(&one) && first_level(&one).is_some(), "of no grouping column, its one group of every partition (D1219)");
    assert!(!crosses(&pair(Vec::new(), vec![called("SUM", false)], first())), "of no grouping column, of SUM");
    let seeded = grouping(Vec::new(), (vec![count(false)], vec![Vec::new()]), first(), false);
    assert!(first_level(&seeded).is_none(), "of no grouping column, of seeds");
    assert!(!crosses(&pair(vec![0], vec![count(false)], first())), "by the first's grouping column");
}

/// Verifies: [DESIGN] RULES.md D405, D682, D2520. EXECUTOR.WORKERS of 0
/// is planned by the processors the database counted, from whichever
/// thread it is asked. A count that changes is planned by once a setting
/// changes, and a setting is what it says.
#[test]
fn workers_of_none_set_are_the_processors_counted() {
    let db = crate::db::Database::new();
    let state = db.snapshot().unwrap();
    assert!(state.jobs.processors().get() >= 1, "counted as it started");
    state.jobs.processors().simulate(Some(5));
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(0, 0))).unwrap();
    let planned = db.snapshot().unwrap();
    let asked = std::thread::scope(|s| s.spawn(|| workers_of(&planned)).join().unwrap());
    assert_eq!((asked, workers_of(&planned)), (5, 5));
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(3, 0))).unwrap();
    assert_eq!(workers_of(&db.snapshot().unwrap()), 3, "a setting is what it says");
}

/// Verifies: [DESIGN] RULES.md D1089. Whether a grouping's exchange
/// outweighs its threads counts its columns by its table's statistics as
/// its statement first saw them. A statement that asked before they were
/// gathered counts none, though they are gathered before it asks again,
/// so on one thread the exchange does not outweigh; one asking after
/// counts them, and on one thread it does.
#[test]
fn a_grouping_s_exchange_counts_by_the_statistics_its_statement_saw() {
    let (db, st) = crate::physical::seen::ungathered(&[("T", 1_000, 1_000)]);
    let seen = Seen::default();
    assert!(seen.statistics(&st, &crate::physical::seen::named("T")).is_none());
    db.analyze("X.T").unwrap();
    let mut grouped = grouping(vec![0], (Vec::new(), Vec::new()), crate::physical::seen::scanned("T"), false);
    if let Plan::Aggregate { est, .. } = &mut grouped {
        *est = 1_000.0_f64;
    }
    assert!(!exchange::outweighs(&st, &seen, &grouped, 1_000, (100, 1)), "gathered since its statement asked");
    assert!(exchange::outweighs(&st, &Seen::default(), &grouped, 1_000, (100, 1)), "a statement asking afresh");
}

/// Verifies: [DESIGN] RULES.md D1570. A scan of a probe its method cuts is
/// a stream a part reads, and one of a probe its method never cuts, a
/// B-link's call, `xml_value`'s lookup of no value or any probe of a
/// plug-in's method, is not, so it is planned whole. It was made a part,
/// which gave way to the serial read as its index gave no cuts (R-TEST-7).
#[test]
fn a_scan_is_a_stream_only_of_a_probe_its_method_cuts() {
    use crate::index::Probe;
    use crate::index::xml::{PathPattern, Target, XmlLookup, XmlProbe};
    let scan = |method: &str, probe: Probe| Plan::IndexScan {
        watch: crate::physical::Watch::default(),
        table: crate::catalog::QualifiedName { auth: "A".into(), ident: "T".into() },
        index: "IX".into(),
        method: method.into(),
        probe,
        slots: Vec::new(),
        reverse: false,
        columns: vec![0],
        detail: String::new(),
        est: 100.0_f64,
        cost: 1.0_f64,
        covering: false,
        located: false,
        decided: None,
    };
    let lookup = XmlLookup { pattern: PathPattern { steps: Vec::new(), target: Target::Element }, comparisons: Vec::new(), row: None };
    let bare = || Probe::Xml(Box::new(XmlProbe { queries: Vec::new(), answered: false, lookups: vec![lookup.clone()], any: false }));
    assert_eq!(stream(&scan(crate::index::BTREE_METHOD, Probe::All)), Some(100));
    assert_eq!(stream(&scan(crate::index::XML_PATH_METHOD, bare())), Some(100));
    assert_eq!(stream(&scan(crate::index::BTREE_METHOD, crate::index::cut_check::any_call())), None);
    assert_eq!(stream(&scan(crate::index::XML_VALUE_METHOD, bare())), None);
    assert_eq!(stream(&scan("a_plugin", Probe::All)), None);
}

/// A scan of `rows` rows of table A.T.
fn scanned(rows: usize) -> Plan {
    Plan::SeqScan {
        watch: crate::physical::Watch::default(),
        table: crate::catalog::QualifiedName { auth: "A".into(), ident: "T".into() },
        columns: vec![0],
        rows,
        cost: 1.0_f64,
        order: Vec::new(),
        backward: false,
        most: None,
        located: false,
    }
}

/// An index join of `left`, of rows kept as `outer` says, of a condition a
/// worker evaluates alone or, not `calm`, one of a parameter's value.
fn probing(outer: super::super::Preserved, calm: bool, left: Plan) -> Plan {
    let integer = crate::value::DataType::Exact { precision: 10, scale: 0, spelled: crate::value::Spelled::Integer };
    let other = if calm { Expr::Column(1) } else { Expr::Dynamic(crate::logical::Slot { index: 0, data_type: integer, at: 0 }) };
    Plan::IndexJoin {
        watch: crate::physical::Watch::default(),
        outer,
        spatial: None,
        left: Box::new(left),
        table: crate::catalog::QualifiedName { auth: "A".into(), ident: "D".into() },
        index: "D_K".into(),
        method: "btree".into(),
        probe: super::super::JoinProbe::Prefix(vec![0].into_boxed_slice()),
        cond: Some(Box::new(Cond::Compare(Expr::Column(0), crate::value::CompOp::Ne, other))),
        width: 1,
        columns: vec![0].into_boxed_slice(),
        detail: "".into(),
        est: 1.0_f64,
        cost: 1.0_f64,
        located: false,
    }
}

/// Verifies: [DESIGN] (RULES.md D3989) An index join whose probes a worker
/// makes alone is a step of its left's stream, reading the rows its left
/// reads, so a grouping over it is a part of the same pipeline; not a FULL
/// join, one of a condition a worker cannot evaluate alone, or one over a
/// left that is no stream. Its index probes made the grouping's input end
/// the stream, and the operators over it ran on the statement's thread
/// alone (R-TEST-7).
#[test]
fn an_index_join_a_worker_probes_alone_is_a_step_of_its_stream() {
    use super::super::{Preserved, Unmatched};
    for outer in [Preserved::Inner, Preserved::Outer, Preserved::Semi, Preserved::Anti] {
        assert_eq!(stream(&probing(outer, true, scanned(5000))), Some(5000));
    }
    let both = Preserved::Both(Box::new(Unmatched { filter: None, width: 1 }));
    assert_eq!(stream(&probing(both, true, scanned(5000))), None, "a FULL join");
    assert_eq!(stream(&probing(Preserved::Inner, false, scanned(5000))), None, "of a parameter");
    let grouped = grouping(vec![0], (vec![count(false)], Vec::new()), scanned(5000), false);
    assert_eq!(stream(&probing(Preserved::Inner, true, grouped)), None, "over no stream");
    let over = grouping(vec![0], (vec![count(false)], Vec::new()), probing(Preserved::Inner, true, scanned(5000)), false);
    assert_eq!(rooted(&over, None), Some(5000), "a grouping over it roots its part");
}

/// Verifies: [DESIGN] (RULES.md D3989) A semi join or antijoin by an index
/// leaves out rows as a filter does, and an inner or LEFT join by one is
/// filtered as its left is.
///
/// Decision `matches!(outer, Semi | Anti) || filtered(left)`: a semi join
/// over a bare scan (true, false), an inner join over a filter (false,
/// true), an inner join over a bare scan (false, false).
#[test]
fn a_semi_join_by_an_index_filters_its_stream() {
    use super::super::Preserved;
    let filter = |input: Plan| {
        let cond = Cond::Const(crate::logical::Truth::True);
        Plan::Filter { cond, detail: String::new(), est: 0.0_f64, of_read: false, input: Box::new(input) }
    };
    assert!(filtered(&probing(Preserved::Semi, true, scanned(10))), "a semi join");
    assert!(filtered(&probing(Preserved::Anti, true, scanned(10))), "an antijoin");
    assert!(filtered(&probing(Preserved::Inner, true, filter(scanned(10)))), "over a filter");
    assert!(!filtered(&probing(Preserved::Inner, true, scanned(10))), "an inner join of every row");
    assert!(!filtered(&probing(Preserved::Outer, true, scanned(10))), "a LEFT join of every row");
}

/// Verifies: [DESIGN] (RULES.md D3989) A row a stream reads costs, in an
/// index join that is a step of it, `PROBE_SHARE` rows of work for each
/// row reaching the join, its left's estimate over the rows read, and none
/// of a join a worker does not probe alone, or of none read.
///
/// Decision `depth >= MAX_DEPTH || read <= 0.0`: past the depth (true,
/// false), of none read (false, true), of rows read within it (false,
/// false).
#[test]
fn a_stream_s_probes_cost_their_share_of_its_rows() {
    use super::super::Preserved;
    let share = crate::storage::cost_of(PROBE_SHARE);
    let half = Plan::Filter {
        cond: Cond::Const(crate::logical::Truth::True),
        detail: String::new(),
        est: 50.0_f64,
        of_read: false,
        input: Box::new(scanned(100)),
    };
    let joined = probing(Preserved::Inner, true, half);
    assert!((looped::probe_work(&joined, 100.0_f64, 0) - share / 2.0_f64).abs() < 1e-9_f64, "half the rows probe");
    assert!(looped::probe_work(&joined, 100.0_f64, MAX_DEPTH).abs() < 1e-9_f64, "past the depth walked");
    assert!(looped::probe_work(&joined, 0.0_f64, 0).abs() < 1e-9_f64, "of none read");
    let chained = probing(Preserved::Semi, true, joined);
    assert!((looped::probe_work(&chained, 100.0_f64, 0) - share).abs() < 1e-9_f64, "each join of a chain");
    assert!(looped::probe_work(&probing(Preserved::Inner, false, scanned(100)), 100.0_f64, 0).abs() < 1e-9_f64, "of a parameter");
    assert_eq!(lateral::work_rows(&probing(Preserved::Inner, true, scanned(100)), 1700), 100, "a morsel of probes of every row");
}
