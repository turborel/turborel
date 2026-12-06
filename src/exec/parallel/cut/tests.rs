//! Unit tests of a part sent to another member: its fragment, made where
//! it is asked and run on a member whose tables are kept otherwise, gives
//! morsel by morsel the rows the asking node's pipeline gives, of the row
//! store, of the column store whose groups straddle the cuts, of an index
//! range, and through a hash join, a semi join, a LEFT join and UNION ALL
//! whose built operands are broadcast (RULES.md R-TEST-1, R-TEST-2).

use super::*;
use crate::catalog::QualifiedName;
use crate::db::Database;
use crate::logical::{Cond, Expr, OuterJoin};
use crate::physical::{JoinKey, PhysicalPlanner, SemiJoin, SemiMethod};
use crate::spread::fragment::{built, decode};
use crate::txn::NO_TRANSACTION;
use crate::value::{CompOp, Decimal, Value};

mod indexes;

/// The rows T and U are given, the same on every member.
const ROWS: u64 = 9000;

/// A member's database, T kept as `kept` says, U by row, the same rows
/// written alike, so each row has the same id on every member. Some of T's
/// rows are changed and deleted after it is maintained, so its tree
/// shadows rows of its groups.
fn member(kept: &str) -> Database {
    let db = Database::new();
    db.schema(&format!(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (K INTEGER NOT NULL, N INTEGER, W VARCHAR(20)) {kept}
           CREATE TABLE U (K INTEGER NOT NULL, V VARCHAR(10))"
    ))
    .unwrap();
    let a = db.session("A");
    a.run("CREATE INDEX UK ON U (K)").unwrap();
    for first in (0..ROWS).step_by(500) {
        let ts: Vec<String> = (first..first.saturating_add(500)).map(|k| format!("({k}, {}, 'w{}')", k % 7, k % 13)).collect();
        a.run(&format!("INSERT INTO T VALUES {}", ts.join(", "))).unwrap();
        let us: Vec<String> =
            (first..first.saturating_add(500)).filter(|k| k.is_multiple_of(3)).map(|k| format!("({k}, 'v{k}')")).collect();
        a.run(&format!("INSERT INTO U VALUES {}", us.join(", "))).unwrap();
    }
    a.commit().unwrap();
    db.maintain().unwrap();
    a.run("UPDATE T SET N = 100 + N WHERE MOD(K, 37) = 4").unwrap();
    a.run("DELETE FROM T WHERE MOD(K, 41) = 5").unwrap();
    a.commit().unwrap();
    db.set_setting("EXECUTOR.MORSEL_ROWS", &Value::Exact(Decimal::new(1500, 0))).unwrap();
    db
}

/// The members, T kept by row, in groups of 2048 rows, and in groups of
/// 3000 sorted by W, so the groups of each straddle the others' cuts.
fn members() -> Vec<Database> {
    vec![
        member(""),
        member("USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 2048)"),
        member("USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 3000, COLUMNSTORE.ORDER = 'W')"),
    ]
}

/// The state `db` executes in now.
fn state_of(db: &Database) -> Db {
    Db::from(db.snapshot().unwrap())
}

/// The rows of each morsel of `part`, each written out, in order.
fn morsels_of(part: &CutPart) -> Vec<Vec<String>> {
    (0..part.morsels()).map(|n| part.morsel(n).unwrap().map(|r| format!("{:?}", r.unwrap())).collect()).collect()
}

/// Asserts that `plan`, a part's pipeline, made on each member and run on
/// each other, gives there morsel by morsel the rows it gives where made.
/// It holds `built` operands, and its rows are many.
fn spread_alike(dbs: &[Database], plan: &Plan, operands: usize) {
    assert_eq!(built(plan).len(), operands);
    for (m, asker) in dbs.iter().enumerate() {
        let at = state_of(asker);
        let (here, bytes) = CutPart::sent(plan, (&at, NO_TRANSACTION)).unwrap().expect("a pipeline");
        let cuts = here.pipeline.cuts().expect("its cuts");
        let rows = here.pipeline.built_rows().expect("its built rows");
        let settled = crate::spread::fragment::settled(plan, (&at, NO_TRANSACTION)).unwrap();
        let sent = crate::spread::fragment::broadcast(&settled, rows).expect("its operands broadcast");
        assert!(crate::spread::fragment::encode(&sent, &at, &cuts).is_some(), "a part a member runs alone: {sent:?}");
        let bytes = bytes.expect("the bytes sent");
        let expected = morsels_of(&here);
        assert!(expected.len() > 1 && expected.iter().map(Vec::len).sum::<usize>() > 100, "many morsels of many rows");
        for (o, other) in dbs.iter().enumerate() {
            let state = state_of(other);
            let fragment = decode(&bytes, &state).unwrap();
            let part = CutPart::of(&fragment.plan, (&state, NO_TRANSACTION), &fragment.cuts).unwrap().expect("cut as asked");
            assert_eq!(morsels_of(&part), expected, "made on member {m}, run on member {o}");
        }
    }
}

/// `plan` below its projections and parallel parts.
fn below_parallel(mut plan: Plan) -> Plan {
    loop {
        if let Plan::Project { input, .. } = plan {
            plan = *input;
            continue;
        }
        if let Plan::Parallel(p) = plan {
            plan = p.input;
            continue;
        }
        return plan;
    }
}

/// The name of table `t` of schema A.
fn name(t: &str) -> QualifiedName {
    QualifiedName { auth: "A".into(), ident: t.into() }
}

/// The scan of `columns` of table `t` of schema A.
fn scan(t: &str, columns: Vec<usize>) -> Box<Plan> {
    Box::new(Plan::SeqScan {
        watch: crate::physical::Watch::default(),
        table: name(t),
        columns,
        rows: 0,
        cost: 0.0_f64,
        order: Vec::new(),
        backward: false,
        most: None,
        located: false,
    })
}

/// The join keys of T's K and U's K.
fn keys() -> Vec<JoinKey> {
    vec![JoinKey { left: 0, right: 0, nulls: false }]
}

/// Verifies: [DESIGN] (RULES.md D1508) a filtered scan of T made on a
/// member, T kept by row or in groups, and run on each other, its groups
/// straddling the cuts, sorted by a column and not, gives morsel by morsel
/// the same rows, those its tree shadows as they are now; as the filter
/// the planner made of a statement, with a call, LIKE and IN.
#[test]
fn a_filtered_scan_gives_each_morsel_alike_on_every_member() {
    let dbs = members();
    let a = dbs[0].session("A");
    let (st, optimized) = a.optimized("SELECT K, N, W FROM T WHERE UPPER(W) LIKE 'W1%' OR N IN (1, 3, 104) OR K < 50").unwrap();
    let plan = below_parallel(PhysicalPlanner::new(&st).plan(&optimized));
    assert!(matches!(&plan, Plan::Filter { input, .. } if matches!(&**input, Plan::SeqScan { .. })), "{plan:?}");
    spread_alike(&dbs, &plan, 0);
    let big = Cond::Compare(Expr::Column(0), CompOp::Ge, Expr::Const(Value::Exact(Decimal::new(100, 0))));
    spread_alike(&dbs, &Plan::Filter { cond: big, detail: String::new(), est: 0.0_f64, of_read: true, input: scan("T", vec![0, 1, 2]) }, 0);
}

/// Verifies: [DESIGN] (RULES.md D1508) an index scan of a range of U's
/// keys, cut at its index's keys where it is made, gives morsel by morsel
/// the same rows on every member.
#[test]
fn an_index_range_gives_each_morsel_alike_on_every_member() {
    let dbs = members();
    let st = state_of(&dbs[0]);
    let ix = crate::catalog::Catalog::indexes(&*st.catalog, &name("U")).into_iter().next().expect("U's index").clone();
    let exact = |n: i128| Value::Exact(Decimal::new(n, 0));
    let probe = crate::index::Probe::Range {
        equal: Vec::new(),
        low: Box::new((CompOp::Ge, exact(300))),
        high: Box::new((CompOp::Le, exact(8000))),
    };
    let wide = Plan::IndexScan {
        watch: crate::physical::Watch::default(),
        table: name("U"),
        index: ix.name,
        method: ix.method,
        probe,
        slots: Vec::new(),
        runs: Vec::new(),
        reverse: false,
        columns: vec![0, 1],
        detail: String::new(),
        est: 3000.0_f64,
        cost: 1.0_f64,
        covering: false,
        located: false,
        decided: None,
    };
    spread_alike(&dbs, &wide, 0);
}

/// The hash join of T's scan with U's on K, its probing side filtered.
fn hash_join() -> Plan {
    let seven = Cond::Compare(Expr::Column(1), CompOp::Ne, Expr::Const(Value::Exact(Decimal::new(3, 0))));
    let left = Box::new(Plan::Filter { cond: seven, detail: String::new(), est: 0.0_f64, of_read: true, input: scan("T", vec![0, 1, 2]) });
    Plan::HashJoin { left, right: scan("U", vec![0, 1]), keys: keys(), detail: String::new(), est: 0.0_f64 }
}

/// Verifies: [DESIGN] (RULES.md D1510) a hash join's built operand, U,
/// broadcast as the rows the asking node built of it, gives on every
/// member morsel by morsel the rows of T joined as where it is asked;
/// and so does a projection over it.
#[test]
fn a_hash_join_with_its_operand_broadcast_gives_each_morsel_alike() {
    let dbs = members();
    spread_alike(&dbs, &hash_join(), 1);
    let projected = Plan::Project { exprs: vec![Expr::Column(4), Expr::Column(0)], detail: String::new(), input: Box::new(hash_join()) };
    spread_alike(&dbs, &projected, 1);
}

/// Verifies: [DESIGN] (RULES.md D1510, D1075, D1076) a hashed semi join, an
/// antijoin and a LEFT join of T with U, each U broadcast, give on every
/// member morsel by morsel the rows they give where asked.
#[test]
fn semi_anti_and_left_joins_give_each_morsel_alike() {
    let dbs = members();
    for anti in [false, true] {
        let semi = SemiJoin {
            anti,
            method: SemiMethod::Hash,
            left: *scan("T", vec![0, 1, 2]),
            right: *scan("U", vec![0, 1]),
            keys: keys(),
            cond: None,
            widths: (3, 2),
            detail: String::new(),
            est: 0.0_f64,
        };
        spread_alike(&dbs, &Plan::SemiJoin(Box::new(semi)), 1);
    }
    let left = Plan::OuterJoin {
        kind: OuterJoin::Left,
        left: scan("T", vec![0, 1, 2]),
        right: scan("U", vec![0, 1]),
        keys: keys(),
        cond: None,
        widths: (3, 2),
        detail: String::new(),
        est: 0.0_f64,
    };
    spread_alike(&dbs, &left, 1);
}

/// Verifies: [DESIGN] (RULES.md D1508, D1510) UNION ALL of a hash join of
/// T and of U's scan, its branches' morsels numbered on, the left's
/// first, gives on every member morsel by morsel the rows of the append
/// where asked, each branch cut by its own cuts.
#[test]
fn union_all_gives_each_morsel_alike() {
    let dbs = members();
    let project = |input: Plan, exprs: Vec<Expr>| Plan::Project { exprs, detail: String::new(), input: Box::new(input) };
    let left = project(hash_join(), vec![Expr::Column(0), Expr::Column(4)]);
    let right = project(*scan("U", vec![0, 1]), vec![Expr::Column(0), Expr::Column(1)]);
    spread_alike(&dbs, &Plan::Append { left: Box::new(left), right: Box::new(right), est: 0.0_f64 }, 1);
}

/// Verifies: [DESIGN] (RULES.md D1508) MC/DC of a cut honoured: a part cut
/// with as many cuts as branches, each of its branch's kind, is kept; one
/// of fewer cuts, of more, or of a kind its branch is not, gives way.
#[test]
fn a_pipeline_gives_way_where_a_cut_cannot_be_honoured() {
    let dbs = members();
    let state = state_of(&dbs[1]);
    let plan = hash_join();
    let (here, _) = CutPart::sent(&plan, (&state, NO_TRANSACTION)).unwrap().unwrap();
    let cuts = here.pipeline.cuts().unwrap();
    let kept = |given: &[Cuts]| CutPart::of(&plan, (&state, NO_TRANSACTION), given).unwrap().is_some();
    assert!(kept(&cuts));
    assert!(!kept(&[]), "fewer");
    assert!(!kept(&[cuts[0].clone(), cuts[0].clone()]), "more");
    assert!(!kept(&[Cuts::Keys(Vec::new())]), "of an index's kind");
}

/// Verifies: [DESIGN] (RULES.md D1509) a pipeline recounted counts each
/// morsel's rows at its counted operator anew, its counts its own, the
/// first's left as they were, sharing its built table.
#[test]
fn a_recounted_pipeline_counts_its_morsels_alone() {
    let dbs = members();
    let state = state_of(&dbs[0]);
    let count = Arc::new(NodeCount::default());
    let counted = Plan::Counted(Box::new(crate::physical::Counted { count: Arc::clone(&count), input: hash_join() }));
    let (part, _) = CutPart::sent(&counted, (&state, NO_TRANSACTION)).unwrap().unwrap();
    let (copy, counts) = part.recounted();
    let made: Vec<&Arc<NodeCount>> = counts.iter().flatten().flatten().collect();
    assert_eq!(made.len(), 1, "one counted step: {counts:?}");
    let rows = copy.morsel(0).unwrap().count();
    let shown = format!("{:?}", made[0]);
    assert!(shown.contains(&format!("rows: {rows}")), "{shown}");
    assert!(format!("{count:?}").contains("rows: 0"), "the first's untouched: {count:?}");
    assert!(std::ptr::addr_eq(Arc::as_ptr(&part.pipeline.branches[0].split), Arc::as_ptr(&copy.pipeline.branches[0].split)));
}
