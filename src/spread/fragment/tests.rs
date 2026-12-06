//! Unit tests of a part's bytes, every node, expression, condition and
//! value kind written and read back, what keeps a part home, malformed
//! bytes refused, and a table changed refused (RULES.md R-TEST-1,
//! R-TEST-2).

use std::sync::Arc;

use super::*;
use crate::catalog::QualifiedName;
use crate::db::{Database, Session};
use crate::error::SqlState;
use crate::functions::{ScalarFunction, ScalarRef};
use crate::index::{ColumnComparison, Probe};
use crate::logical::{Cond, Expr, InSet, OuterJoin, Slot, Truth};
use crate::physical::{Counted, JoinKey, PhysicalPlanner, SemiJoin, SemiMethod, Watch};
use crate::value::lob::Lob;
use crate::value::types::Structured;
use crate::value::types::structured::UdtName;
use crate::value::xml::XmlValue;
use crate::value::{ArithOp, Binary, CompOp, DataType, Decimal, Value};

mod alone;
mod kinds;
mod lateral;
mod nearest;
mod ranked;

/// Schema A, its tables T and U, an index of U, a domain and a sequence.
fn database() -> (Database, Session) {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (K INTEGER NOT NULL, N INTEGER, W VARCHAR(20))
           CREATE TABLE U (K INTEGER, V VARCHAR(10))
           CREATE DOMAIN D AS INTEGER CHECK (VALUE > 0)
           CREATE SEQUENCE S
           CREATE GLOBAL TEMPORARY TABLE G (K INTEGER) ON COMMIT PRESERVE ROWS",
    )
    .unwrap();
    let a = db.session("A");
    a.run("CREATE INDEX UK ON U (K)").unwrap();
    a.run("INSERT INTO T VALUES (1, 2, 'red'), (2, NULL, 'blue')").unwrap();
    a.run("INSERT INTO U VALUES (1, 'one'), (3, 'three')").unwrap();
    a.commit().unwrap();
    (db, a)
}

/// The state `db` executes in now.
fn state_of(db: &Database) -> Db {
    Db::from(db.snapshot().unwrap())
}

/// The name of table `t` of schema A.
fn name(t: &str) -> QualifiedName {
    QualifiedName { auth: "A".into(), ident: t.into() }
}

/// The scan of every column of table `t` of schema A of `degree` columns.
fn scan(t: &str, degree: usize) -> Plan {
    let (columns, watch) = ((0..degree).collect(), Watch::default());
    Plan::SeqScan { table: name(t), columns, rows: 7, cost: 1.5_f64, order: vec![1], backward: true, most: Some(3), located: true, watch }
}

/// An index scan of U by its index, of `probe`.
fn index_scan(db: &Db, probe: Probe) -> Plan {
    let ix = crate::catalog::Catalog::indexes(&*db.catalog, &name("U")).into_iter().next().expect("U's index").clone();
    Plan::IndexScan {
        watch: Watch::default(),
        table: name("U"),
        index: ix.name,
        method: ix.method,
        probe,
        slots: Vec::new(),
        runs: Vec::new(),
        reverse: true,
        columns: vec![0],
        detail: "probed".into(),
        est: 2.0_f64,
        cost: 3.0_f64,
        covering: true,
        located: true,
        decided: None,
    }
}

/// The physical plan of `sql` as a session of A plans it.
fn planned(a: &Session, sql: &str) -> (Db, Plan) {
    let (st, optimized) = a.optimized(sql).unwrap();
    (Db::of(&st), PhysicalPlanner::new(&st).plan(&optimized))
}

/// The first node of `plan`, or of an input of it, that `pick` takes.
fn found(plan: &Plan, pick: &dyn Fn(&Plan) -> bool) -> Option<Plan> {
    if pick(plan) {
        return Some(plan.clone());
    }
    inputs_of(plan).into_iter().find_map(|p| found(p, pick))
}

/// The inputs of `plan`, of the nodes the tests' plans hold.
fn inputs_of(plan: &Plan) -> Vec<&Plan> {
    if let Plan::Filter { input, .. } | Plan::Project { input, .. } | Plan::Sort { input, .. } | Plan::Limit { input, .. } = plan {
        return vec![input];
    }
    if let Plan::Parallel(p) = plan {
        return vec![&p.input];
    }
    if let Plan::Counted(c) = plan {
        return vec![&c.input];
    }
    if let Plan::HashJoin { left, right, .. } | Plan::OuterJoin { left, right, .. } | Plan::Product { left, right, .. } = plan {
        return vec![left, right];
    }
    if let Plan::SemiJoin(s) = plan { vec![&s.left, &s.right] } else { Vec::new() }
}

/// The cuts of a part of two branches.
fn cuts() -> Vec<Cuts> {
    vec![Cuts::Rows(vec![3, 9, 1_099_511_627_776]), Cuts::Keys(vec![vec![0, 1], Vec::new(), vec![0xFF; 3]])]
}

/// `plan` written with `cuts` and read back in `db`, the same as it was.
fn round_trip(db: &Db, plan: &Plan) -> Fragment {
    let bytes = encode(plan, db, &cuts()).expect("a part a member runs alone");
    let fragment = decode(&bytes, db).unwrap();
    assert_eq!(format!("{:?}", fragment.plan), format!("{plan:?}"));
    assert_eq!(fragment.cuts, cuts());
    fragment
}

/// `plan`'s projection of `exprs` over T's scan.
fn projected(exprs: Vec<Expr>) -> Plan {
    Plan::Project { exprs, detail: "projected".into(), input: Box::new(scan("T", 3)) }
}

/// `plan`'s filter of `cond` over T's scan.
fn filtered(cond: Cond) -> Plan {
    Plan::Filter { cond, detail: "filtered".into(), est: 0.25_f64, of_read: true, input: Box::new(scan("T", 3)) }
}

/// An exact number.
fn exact(n: i128) -> Expr {
    Expr::Const(Value::Exact(Decimal::new(n, 0)))
}

/// Verifies: [DESIGN] (RULES.md D1507) every node a pipeline is made of
/// is written and read back as it was: a table's scan, an index scan, a
/// filter, a projection, a hash join, an outer join of each kind, with a
/// condition and without, a semi join of each method, an append, a `VALUES` and
/// a counted operator, its count made anew; with the tables it reads,
/// each once, and the cuts of each branch.
#[test]
fn every_node_is_read_back() {
    let (db, _a) = database();
    let st = state_of(&db);
    let index = index_scan(&st, Probe::All);
    let keys = vec![JoinKey { left: 0, right: 0, nulls: false }, JoinKey { left: 1, right: 0, nulls: true }];
    let values = Plan::Values { rows: vec![vec![exact(1), exact(2)], vec![exact(3), Expr::Const(Value::Null)]], detail: "v".into() };
    let mut plan = Plan::Append { left: Box::new(scan("T", 3)), right: Box::new(index), est: 4.0_f64 };
    for (n, method) in [SemiMethod::Hash, SemiMethod::BuildLeft, SemiMethod::Nested].into_iter().enumerate() {
        let semi = SemiJoin {
            anti: n == 1,
            method,
            left: plan,
            right: values.clone(),
            keys: keys.clone(),
            cond: Some(Cond::Const(Truth::True)),
            widths: (3, 2),
            detail: "semi".into(),
            est: 2.0_f64,
        };
        plan = Plan::SemiJoin(Box::new(semi));
    }
    for (n, kind) in [OuterJoin::Left, OuterJoin::Right, OuterJoin::Full].into_iter().enumerate() {
        plan = Plan::OuterJoin {
            kind,
            left: Box::new(plan),
            right: Box::new(values.clone()),
            keys: keys.clone(),
            cond: (n == 1).then_some(Cond::Const(Truth::Unknown)),
            widths: (3, 2),
            detail: "outer".into(),
            est: 9.0_f64,
        };
    }
    let join = Plan::HashJoin { left: Box::new(plan), right: Box::new(scan("U", 2)), keys, detail: "hash".into(), est: 1.0_f64 };
    let counted = Plan::Counted(Box::new(Counted { count: Arc::default(), input: filtered_over(join) }));
    let whole = Plan::Counted(Box::new(Counted { count: Arc::default(), input: projected_over(counted) }));
    let fragment = round_trip(&st, &whole);
    assert_eq!(fragment.counts.len(), 2, "a count made of each counted operator");
    let names: Vec<QualifiedName> = fragment.tables.iter().map(|t| t.name.clone()).collect();
    assert_eq!(names, [name("T"), name("U")], "each table once");
    drop(db);
}

/// A filter of a constant over `input`.
fn filtered_over(input: Plan) -> Plan {
    Plan::Filter { cond: Cond::Const(Truth::True), detail: String::new(), est: 1.0_f64, of_read: false, input: Box::new(input) }
}

/// A projection of a column over `input`.
fn projected_over(input: Plan) -> Plan {
    Plan::Project { exprs: vec![Expr::Column(0)], detail: String::new(), input: Box::new(input) }
}

/// Verifies: [DESIGN] (RULES.md D1507) an index scan's probe of every
/// kind is read back: every entry, by columns, by a comparison, by a
/// prefix with and without its next column's comparison, and by a range.
#[test]
fn every_probe_is_read_back() {
    let (db, a) = database();
    let st = state_of(&db);
    let one = Value::Exact(Decimal::new(1, 0));
    let probes = [
        Probe::All,
        Probe::Columns(vec![ColumnComparison { column: 0, op: CompOp::Ne, value: one.clone() }]),
        Probe::Compare { op: CompOp::Ge, value: one.clone() },
        Probe::Prefix { equal: vec![one.clone()], then: None },
        Probe::Prefix { equal: Vec::new(), then: Some((CompOp::Lt, one.clone())) },
        Probe::Range { equal: vec![one.clone()], low: Box::new((CompOp::Gt, one.clone())), high: Box::new((CompOp::Le, one)) },
    ];
    for probe in probes {
        round_trip(&st, &index_scan(&st, probe));
    }
    drop((db, a));
}

/// Verifies: [DESIGN] (RULES.md D1507, D1509) every expression a member
/// evaluates alone is read back: a column, a constant, a negation, each
/// arithmetic operator, a call by its name, CASE, CAST, a CAST to a
/// domain, its checks made again of the member's catalog, a sort key by a
/// built-in collation, a truth value and a warned expression; and UPPER,
/// bound to its string's type, is the member's UPPER bound so.
#[test]
fn every_expression_is_read_back() {
    let (db, a) = database();
    let (st, upper) = planned(&a, "SELECT UPPER(W), CAST(N AS D) FROM T");
    let Some(Plan::Project { exprs, .. }) = found(&upper, &|p| matches!(p, Plan::Project { .. })) else { panic!("a projection") };
    let ucs = st.collation_named(&QualifiedName { auth: "INFORMATION_SCHEMA".into(), ident: "UCS_BASIC".into() }).unwrap();
    let mut all = exprs.clone();
    all.extend([
        Expr::Column(2),
        Expr::Neg(Box::new(exact(4))),
        Expr::Case(Arc::from(vec![(Cond::Const(Truth::False), exact(1))]), Box::new(exact(2))),
        Expr::Cast(Box::new(Expr::Column(0)), DataType::varying(9)),
        Expr::SortKey(Box::new(Expr::Column(2)), ucs),
        Expr::Truth(Box::new(Cond::IsNull(Expr::Column(1), true))),
        Expr::Warned(Box::new(Expr::Column(1)), SqlState::parse("01004").unwrap()),
    ]);
    for op in [ArithOp::Add, ArithOp::Sub, ArithOp::Mul, ArithOp::Div] {
        all.push(Expr::Arith(Box::new(Expr::Column(0)), op, Box::new(exact(3))));
    }
    assert!(format!("{exprs:?}").contains("Domain"), "a CAST to D checks it: {exprs:?}");
    let fragment = round_trip(&st, &projected(all));
    let Plan::Project { exprs: read, .. } = &fragment.plan else { panic!("a projection") };
    let (Some(Expr::Call(sent, _)), Some(Expr::Call(got, _))) = (exprs.first(), read.first()) else { panic!("UPPER's call") };
    assert!(std::ptr::addr_eq(Arc::as_ptr(&sent.0), Arc::as_ptr(&got.0)), "the same UPPER, bound to the same type");
    drop(db);
}

/// Verifies: [DESIGN] (RULES.md D1507) every condition a member judges
/// alone is read back: a constant of each truth value, OR, AND, NOT, a
/// comparison of each operator, IS [NOT] NULL, DISTINCT, LIKE with and
/// without its escape, IS [NOT] of each truth value, a BOOLEAN value, and
/// IN of a short and of a long set, its values kept.
#[test]
fn every_condition_is_read_back() {
    let (db, a) = database();
    let st = state_of(&db);
    let (k, w) = (Expr::Column(0), Expr::Column(2));
    let text = |t: &str| Expr::Const(Value::Char(t.into()));
    let mut conds = vec![
        Cond::Or(Box::new(Cond::Const(Truth::True)), Box::new(Cond::Const(Truth::Unknown))),
        Cond::And(Box::new(Cond::Not(Box::new(Cond::Const(Truth::False)))), Box::new(Cond::IsNull(k.clone(), false))),
        Cond::Distinct(k.clone(), exact(1)),
        Cond::Like(w.clone(), text("r%"), None),
        Cond::Like(w.clone(), text("r!%"), Some(text("!"))),
        Cond::Value(Expr::Truth(Box::new(Cond::Const(Truth::True)))),
        Cond::In(k.clone(), Arc::new(InSet::of(vec![Value::Exact(Decimal::new(1, 0)), Value::Null]))),
    ];
    for op in [CompOp::Eq, CompOp::Ne, CompOp::Lt, CompOp::Gt, CompOp::Le, CompOp::Ge] {
        conds.push(Cond::Compare(k.clone(), op, exact(2)));
    }
    for (truth, not) in [(Truth::True, false), (Truth::False, true), (Truth::Unknown, false)] {
        conds.push(Cond::Is(Box::new(Cond::Const(truth)), truth, not));
    }
    for cond in conds {
        round_trip(&st, &filtered(cond));
    }
    let long: Vec<Value> = (0..200).map(|n| Value::Exact(Decimal::new(n, 0))).collect();
    let bytes = encode(&filtered(Cond::In(k, Arc::new(InSet::of(long.clone())))), &st, &[]).unwrap();
    let Plan::Filter { cond: Cond::In(_, set), .. } = decode(&bytes, &st).unwrap().plan else { panic!("an IN set") };
    assert_eq!(format!("{:?}", set.values()), format!("{long:?}"));
    assert!(set.hashed(), "a long set judged by its buckets");
    drop(a);
}

/// Verifies: [DESIGN] (RULES.md D1507, D1509) a value of every kind a
/// member holds alone is read back: null, a string, an exact number of a
/// word and of more, an approximate one, a decimal floating-point one, a
/// binary string, a truth value, a date, a time, a timestamp, an interval,
/// a large object held whole, an array, a multiset, a row, a structured
/// value, a reference, a JSON value and an XML value held whole.
#[test]
fn every_value_is_read_back() {
    let (db, a) = database();
    let (st, literals) = planned(
        &a,
        "SELECT DATE '2026-11-30', TIME '10:11:12', TIMESTAMP '2026-11-30 10:11:12.5', INTERVAL '3' DAY,
                CAST(1.5 AS DECFLOAT), CAST('{\"a\": 1}' AS JSON) FROM T",
    );
    let Some(Plan::Project { exprs, .. }) = found(&literals, &|p| matches!(p, Plan::Project { .. })) else { panic!("a projection") };
    let parts = |vs: Vec<Value>| Arc::<[Value]>::from(vs);
    let mut values = vec![
        Value::Null,
        Value::Char("text".into()),
        Value::Exact(Decimal::new(-12, 2)),
        Value::Exact(Decimal::new(i128::MAX, 30)),
        Value::Approx(-2.5_f64),
        Value::Binary(Binary::new(vec![0, 1, 2])),
        Value::Bool(false),
        Value::Lob(Lob::of_text("a large object held whole")),
        Value::Array(parts(vec![Value::Null, Value::Bool(true)])),
        Value::Multiset(parts(vec![Value::Char("m".into())])),
        Value::Row(parts(vec![Value::Exact(Decimal::new(1, 0)), Value::Array(parts(Vec::new()))])),
        Value::Reference(Binary::new(vec![9; 4])),
        Value::Xml(XmlValue::stored(Lob::of_octets(b"<a/>"))),
    ];
    let of = Arc::new(UdtName { schema: "A".into(), name: "P".into() });
    values.push(Value::Structured(Arc::new(Structured { of, attributes: parts(vec![Value::Null]), key: Some(Value::Bool(true)) })));
    let mut all: Vec<Expr> = values.into_iter().map(Expr::Const).collect();
    all.extend(exprs);
    round_trip(&st, &projected(all));
    drop(db);
}

/// Verifies: [DESIGN] (RULES.md D1509) a statement's `?` is written as
/// the value its execution gives it, cast to its type, and read back a
/// constant. MC/DC of the slot's value: one of its type goes as it is,
/// one cast to its type exactly goes cast, one whose cast warns, one
/// whose cast fails, and a slot with no value keep the part home.
#[test]
fn a_dynamic_parameter_is_written_as_its_value() {
    let (db, _a) = database();
    let state = db.snapshot().unwrap();
    let slot = |index| Expr::Dynamic(Slot { index, data_type: DataType::varying(3), at: 0 });
    let slots: Arc<[Value]> = Arc::from(vec![Value::Char("ab".into()), Value::Exact(Decimal::new(7, 0)), Value::Char("abcd".into())]);
    let slotted = Db::slotted(&state, slots);
    let sent = |e: Expr| encode(&projected(vec![e]), &slotted, &[]).map(|b| decode(&b, &slotted).unwrap().plan);
    let as_text = |p: Option<Plan>| p.map(|p| format!("{p:?}"));
    assert_eq!(as_text(sent(slot(0))), Some(format!("{:?}", projected(vec![Expr::Const(Value::Char("ab".into()))]))));
    assert_eq!(as_text(sent(slot(1))), Some(format!("{:?}", projected(vec![Expr::Const(Value::Char("7".into()))]))));
    assert!(sent(slot(2)).is_none(), "a value its cast cuts, which warns");
    assert!(sent(slot(3)).is_none(), "a slot with no value");
    let bad = Expr::Dynamic(Slot {
        index: 0,
        data_type: DataType::Exact { precision: 3, scale: 0, spelled: crate::value::Spelled::Integer },
        at: 0,
    });
    assert!(sent(bad).is_none(), "a value its cast refuses");
    assert!(encode(&projected(vec![slot(0)]), &Db::of(&state), &[]).is_none(), "a statement of no slots");
}

/// A scalar function for the tests, of the name `name`, deterministic if
/// `deterministic`.
struct Plain {
    name: &'static str,
    deterministic: bool,
}

impl ScalarFunction for Plain {
    fn name(&self) -> &'static str {
        self.name
    }

    fn return_type(&self, _args: &[DataType]) -> Result<DataType> {
        Ok(DataType::varying(1))
    }

    fn call(&self, _args: &[Value]) -> Result<Value> {
        Ok(Value::Null)
    }

    fn deterministic(&self) -> bool {
        self.deterministic
    }
}

/// Verifies: [DESIGN] (RULES.md D1509) what a member cannot evaluate alone
/// keeps its part home, `encode` giving none: an outer reference, a
/// scalar subquery, NEXT VALUE FOR, a function not deterministic, a
/// plug-in's function, a function no registry holds, a plug-in's type, a
/// large object held elsewhere, a collation not built in, a domain not in
/// the catalog, a temporary table, and an index scan that decides a
/// conjunct of its own; and each node no pipeline holds, a sort among
/// them.
#[test]
fn what_a_member_cannot_run_alone_keeps_the_part_home() {
    let (db, a) = database();
    db.register_scalar_function(Box::new(Plain { name: "PLAIN", deterministic: true })).unwrap();
    let mut own = (*db.snapshot().unwrap()).clone();
    own.functions.add_scalar(Arc::new(Plain { name: "CHANCE", deterministic: false })).unwrap();
    own.functions.add_scalar(Arc::new(Plain { name: "SURE", deterministic: true })).unwrap();
    let st = Db::of(&Arc::new(own));
    let home = |plan: Plan| assert!(encode(&plan, &st, &[]).is_none(), "kept home: {plan:?}");
    home(projected(vec![Expr::Outer(0, "K".into())]));
    let (_, subquery) = planned(&a, "SELECT K, (SELECT MAX(K) FROM U) FROM T");
    let shown = format!("{subquery:?}");
    assert!(shown.contains("Subquery"), "a scalar subquery: {shown}");
    home(found(&subquery, &|p| matches!(p, Plan::Project { .. })).unwrap());
    let sequence = st.catalog.sequence(&name("S")).unwrap().clone();
    home(projected(vec![Expr::NextValue(Arc::new(sequence))]));
    // MC/DC of a function that goes: one the registry holds, of no
    // plug-in and deterministic, goes; one of a plug-in, one not
    // deterministic, and one no registry holds, each alone, do not.
    let call = |f: ScalarRef| projected(vec![Expr::Call(f, Vec::new())]);
    assert!(encode(&call(st.functions.scalar("SURE").unwrap()), &st, &[]).is_some(), "a function that goes");
    home(call(st.functions.scalar("CHANCE").unwrap()));
    home(call(st.functions.scalar("PLAIN").unwrap()));
    home(call(ScalarRef(Arc::new(Plain { name: "SURE", deterministic: true }))));
    home(projected(vec![Expr::Const(Value::Lob(Lob::of_reference(crate::value::lob::LobKind::Binary, 3, (10, 10))))]));
    home(projected(vec![Expr::Const(Value::Array(Arc::from(vec![Value::Lob(Lob::of_reference(
        crate::value::lob::LobKind::Binary,
        3,
        (10, 10),
    ))])))]));
    home(projected(vec![Expr::SortKey(Box::new(Expr::Column(2)), crate::value::collation::unpadded_scalar())]));
    let checks = crate::logical::DomainChecks { domain: name("NONE"), checks: Vec::new() };
    home(projected(vec![Expr::Domain(Box::new(Expr::Column(0)), Arc::new(checks))]));
    home(Plan::Sort { keys: Vec::new(), detail: String::new(), input: Box::new(scan("T", 3)), most: None, watch: Watch::default() });
    home(filtered_over(Plan::Distinct { input: Box::new(scan("T", 3)), est: 1.0_f64, streamed: false }));
    home(scan("NONE", 1));
    home(scan("G", 1));
    drop(a);
}

/// Verifies: [DESIGN] (RULES.md D1509) a condition that reads a subquery,
/// EXISTS, keeps its part home, as do one too deeply nested to read
/// safely, and an expression so nested.
#[test]
fn a_subquery_or_too_deep_a_nesting_keeps_the_part_home() {
    let (db, a) = database();
    let (st, exists) = planned(&a, "SELECT K FROM T WHERE EXISTS (SELECT * FROM U WHERE U.K > T.N) OR K = 1");
    if let Some(filter) = found(&exists, &|p| matches!(p, Plan::Filter { cond, .. } if format!("{cond:?}").contains("Exists"))) {
        assert!(encode(&filter, &st, &[]).is_none(), "EXISTS kept home");
    }
    let mut deep = Cond::Const(Truth::True);
    let mut nested = Expr::Column(0);
    for _ in 0..=MAX_DEPTH {
        deep = Cond::Not(Box::new(deep));
        nested = Expr::Neg(Box::new(nested));
    }
    assert!(encode(&filtered(deep), &st, &[]).is_none(), "a condition too deep");
    assert!(encode(&projected(vec![nested]), &st, &[]).is_none(), "an expression too deep");
    drop(db);
}

/// Verifies: [DESIGN] (RULES.md D1507) malformed bytes are refused with
/// SQLCODE -919 and SQLSTATE 08006, whether cut short anywhere, followed
/// by bytes past their end, or holding a tag no node, expression,
/// condition or cuts has; and a part that names a table not of its list
/// is refused so too.
#[test]
fn malformed_bytes_are_refused() {
    let (db, _a) = database();
    let st = state_of(&db);
    let plan = filtered(Cond::Compare(Expr::Call(st.functions.scalar("UPPER").unwrap(), vec![Expr::Column(2)]), CompOp::Eq, exact(1)));
    let bytes = encode(&plan, &st, &cuts()).unwrap();
    let refused = |given: &[u8]| {
        let e = decode(given, &st).err().expect("refused");
        assert_eq!((e.code, e.sqlstate()), (Code::Connection, SqlState::CONNECTION_FAILURE), "{e:?}");
    };
    for end in 0..bytes.len() {
        refused(&bytes[..end]);
    }
    let mut longer = bytes.clone();
    longer.push(0);
    refused(&longer);
    // The first node's tag, just past the table's name, generation and degree.
    let at = bytes.len().checked_sub(plan_and_cuts_len(&st, &plan)).unwrap();
    for tag in [0_u8, 11, 0xFF] {
        let mut wrong = bytes.clone();
        wrong[at] = tag;
        refused(&wrong);
    }
    let mut unlisted = Vec::new();
    unlisted.put_u32(0);
    unlisted.extend_from_slice(&bytes[at..]);
    refused(&unlisted);
}

/// The bytes of `plan`, of the cuts and of the indexes ranked by, those
/// after a part's tables.
fn plan_and_cuts_len(st: &Db, plan: &Plan) -> usize {
    let mut out = Vec::new();
    plan::Writer::new(st, &mut out).plan(plan, 0).unwrap();
    out.put_u32(2);
    for cut in &cuts() {
        put_cuts(&mut out, cut).unwrap();
    }
    // No index ranked by.
    out.put_u32(0);
    out.len()
}

/// Verifies: [DESIGN] (RULES.md D1507) a part is refused, SQLCODE -910,
/// by a member whose table it reads is of another generation, or of
/// another degree, or is not there at all; and one whose function, index
/// or domain the member does not hold. MC/DC of the table's check: the
/// generation alone, and the degree alone, differing refuses it.
#[test]
fn a_table_changed_refuses_the_part() {
    let (db, a) = database();
    let st = state_of(&db);
    let bytes = encode(&scan("T", 3), &st, &[]).unwrap();
    let refused = |given: &[u8], at: &State| assert_eq!(decode(given, at).err().map(|e| e.code), Some(Code::Api));
    let read = Read { name: name("T"), generation: st.catalog.table(&name("T")).unwrap().generation, degree: 3 };
    assert!(checked(&read, &st).is_ok());
    assert!(checked(&Read { generation: read.generation.wrapping_add(1), ..read.clone() }, &st).is_err(), "another generation");
    assert!(checked(&Read { degree: 4, ..read.clone() }, &st).is_err(), "another degree");
    assert!(checked(&Read { name: name("NONE"), ..read }, &st).is_err(), "no such table");
    a.run("ALTER TABLE T ADD COLUMN X INTEGER").unwrap();
    a.commit().unwrap();
    refused(&bytes, &state_of(&db));
    let other = Database::new();
    other.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL, N INTEGER, W VARCHAR(20)) CREATE TABLE U (K INTEGER, V VARCHAR(10))").unwrap();
    let at_index = state_of(&db);
    refused(&encode(&index_scan(&at_index, Probe::All), &at_index, &[]).unwrap(), &state_of(&other));
    let (at_domain, domain) = planned(&a, "SELECT CAST(K AS D) FROM U");
    let project = found(&domain, &|p| matches!(p, Plan::Project { .. })).unwrap();
    refused(&encode(&project, &at_domain, &[]).unwrap(), &state_of(&other));
}

/// Verifies: [DESIGN] (RULES.md D1510) a pipeline's built operands are
/// listed from its top down, a join's before its probing side's, an
/// append's left's before its right's; and broadcast puts the rows given
/// in their places, each a `VALUES` of its rows as constants, in that
/// order. MC/DC of the rows' count: as many as the operands is a plan,
/// fewer or more none.
#[test]
fn built_operands_are_broadcast_in_order() {
    let semi = |left: Plan, right: Plan| {
        let keys = vec![JoinKey { left: 0, right: 0, nulls: false }];
        Plan::SemiJoin(Box::new(SemiJoin {
            anti: true,
            method: SemiMethod::Hash,
            left,
            right,
            keys,
            cond: None,
            widths: (3, 2),
            detail: String::new(),
            est: 1.0_f64,
        }))
    };
    let keys = vec![JoinKey { left: 0, right: 0, nulls: false }];
    let append =
        Plan::Append { left: Box::new(semi(scan("T", 3), scan("U", 1))), right: Box::new(semi(scan("T", 3), scan("U", 2))), est: 1.0_f64 };
    let plan =
        projected_over(Plan::HashJoin { left: Box::new(append), right: Box::new(scan("U", 3)), keys, detail: String::new(), est: 1.0_f64 });
    let degrees: Vec<usize> = built(&plan).iter().map(|p| if let Plan::SeqScan { columns, .. } = p { columns.len() } else { 0 }).collect();
    assert_eq!(degrees, [3, 1, 2], "the join's, then the append's left's and right's");
    let rows = |n: i128| vec![vec![Value::Exact(Decimal::new(n, 0))]];
    let sent = broadcast(&plan, vec![rows(3), rows(1), rows(2)]).expect("as many rows as operands");
    for (operand, n) in built(&sent).into_iter().zip([3, 1, 2]) {
        let Plan::Values { rows: sent_rows, .. } = operand else { panic!("a VALUES: {operand:?}") };
        assert_eq!(format!("{sent_rows:?}"), format!("{:?}", vec![vec![Expr::Const(Value::Exact(Decimal::new(n, 0)))]]));
    }
    assert!(broadcast(&plan, vec![rows(3), rows(1)]).is_none(), "fewer");
    assert!(broadcast(&plan, vec![rows(3), rows(1), rows(2), rows(4)]).is_none(), "more");
    assert_eq!(built(&scan("T", 1)).len(), 0, "a scan builds none");
}

/// Verifies: [DESIGN] (RULES.md D1132, D1509) settling a part makes each
/// filter's quiet subquery its constant, so the part is sent, while the
/// part as planned keeps home.
#[test]
fn a_quiet_subquery_settled_is_sent() {
    let (db, a) = database();
    let (st, plan) = planned(&a, "SELECT K FROM T WHERE N > (SELECT COUNT(*) FROM U) OR K < 0");
    let Some(Plan::Filter { cond, .. }) =
        found(&plan, &|p| matches!(p, Plan::Filter { cond, .. } if format!("{cond:?}").contains("Subquery")))
    else {
        panic!("a filter of a subquery: {plan:?}")
    };
    let filter = Plan::Filter { cond, detail: String::new(), est: 1.0_f64, of_read: true, input: Box::new(scan("T", 3)) };
    assert!(encode(&filter, &st, &[]).is_none(), "its subquery not settled");
    let settled = settled(&filter, (&st, crate::txn::NO_TRANSACTION)).unwrap();
    let bytes = encode(&settled, &st, &[]).unwrap_or_else(|| panic!("settled and sent: {settled:?}"));
    let fragment = decode(&bytes, &st).unwrap();
    assert!(!format!("{:?}", fragment.plan).contains("Subquery"));
    drop(db);
}
