//! [X3.135-1986 §5.11, §5.13, §5.16, §5.17, §5.24] Running subqueries and
//! applying the predicates over them.
//!
//! A subquery is "effectively executed for each row" (or group) its
//! predicate is applied to [X3.135-1986 §5.21 GR3, §5.23 GR4]. \[DESIGN\]
//! Its result depends only on the values of its outer references, so the
//! `Runner` keeps the rows it gave for each, and runs it once for each
//! distinct set of values, and once in all for a subquery with none. A run
//! binds the values into the subquery's plan (`Subquery::bound`), so they
//! are constants, and optimizes and plans it as any query, so a correlated
//! comparison becomes one an index can answer. Its plan made with its outer
//! references as slots is kept once its runs show the values choose no
//! other, and each later run fills it instead (`subquery/planned.rs`,
//! RULES.md D675).
//!
//! A subquery run EXECUTOR.DECORRELATE_AFTER_RUNS times, for as many sets
//! of values, is run once more instead without its equalities with outer
//! references, if it can be (`Subquery::decorrelated`). Its rows are kept by those
//! columns' values (`value::bucket`), and the rows for any outer values
//! are those whose columns equal them [X3.135-1986 §5.11]. Until then, a
//! run per set of values, an index probe if it has one, costs less. One
//! whose run is a probe of a unique key waits until its probes cost what
//! its build would (`subquery/probed.rs`, RULES.md D790).
//!
//! \[DESIGN\] RULES.md D38. A subquery's rows outgrowing the work area are
//! spilled to a run (`exec/join/rescan.rs`), and a decorrelated subquery's
//! to a table keyed by bucket (`exec/join.rs`), the rows for a set of outer
//! values read from it as they are gathered. The runs kept for their outer
//! values are kept while they fit the work area in all, each counted with
//! its key and entry, and one that spilled as its area's bytes. A
//! subquery's with no outer references is always kept, as it is its only
//! run.

mod drawn;
mod planned;
mod pointed;
mod probed;
mod quantified;

pub use drawn::Drawn;
pub use planned::KeptSubqueries;
pub(crate) use planned::slot_type;

use std::cell::{Cell, OnceCell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use super::join::{Built, Full, Rescanned, Right};
use super::work::{Bag, ENTRY_BYTES, Work};
use super::{Db, Opening, RowIter, broken, execute};
use crate::catalog::SequenceDesc;
use crate::db::State;
use crate::error::{Result, Warnings};
use crate::fulltext::rank::Statistics;
use crate::logical::{Decorrelated, Invocation, LogicalPlan, Subquery};
use crate::optimizer::RuleContext;
use crate::physical::{JoinKey, PhysicalPlanner, Plan};
use crate::spill::heap_bytes;
use crate::storage::Row;
use crate::sync::lock_builtin;
use crate::txn::{Stop, TxId};
use crate::value::{Bucket, LikePatterns, NormKey, Value, bucket, compare};

/// \[DESIGN\] The default of EXECUTOR.DECORRELATE_AFTER_RUNS, the runs of a
/// subquery, for as many sets of outer values, after which it is
/// decorrelated, if it can be.
pub const DEFAULT_DECORRELATE_AFTER: usize = 8;

/// \[DESIGN\] The rows a subquery gave, read from the first each time, in
/// memory, or, once they outgrew the work area, in a run of its spill area
/// (RULES.md D38). A copy shares them, held once.
#[derive(Clone)]
pub struct SubqueryRows {
    of: Arc<Gave>,
}

/// What a `SubqueryRows` and its copies share.
struct Gave {
    rows: Mutex<Rescanned>,
    /// The database, in whose work areas what is made of the rows is kept.
    db: Arc<State>,
    /// Whether the rows spilled.
    spilled: bool,
    /// What the comparisons of a value with every row ask of them, made the
    /// first time one does (`subquery/quantified.rs`).
    summary: Mutex<Option<Arc<quantified::Summary>>>,
    agreeing: Mutex<quantified::Agreeing>,
}

impl SubqueryRows {
    /// The rows `rows`, of a spill area if `spilled`, of `db`.
    fn of(rows: Rescanned, db: &Arc<State>) -> SubqueryRows {
        let spilled = matches!(rows, Rescanned::Spilled(..));
        let (summary, agreeing) = (Mutex::new(None), Mutex::new(quantified::Agreeing::default()));
        SubqueryRows { of: Arc::new(Gave { rows: Mutex::new(rows), db: Arc::clone(db), spilled, summary, agreeing }) }
    }

    /// The rows `rows`, held in memory, of `db`, a few, as one probe of a
    /// unique key finds.
    pub fn held(rows: Vec<Row>, db: &Arc<State>) -> SubqueryRows {
        SubqueryRows::of(Rescanned::Held(Arc::new(rows)), db)
    }

    /// Its rows, from the first, in order.
    ///
    /// # Errors
    ///
    /// The spill area's, reading them.
    pub fn rows(&self) -> Result<RowIter> {
        lock_builtin(&self.of.rows).pass()
    }

    /// Its first `n` rows, or as many as it has.
    ///
    /// # Errors
    ///
    /// As `rows`.
    pub fn first(&self, n: usize) -> Result<Vec<Row>> {
        self.rows()?.take(n).collect()
    }

    /// What `read` makes of its first `n` rows, or as many as it has,
    /// read where they are held, with no copy made of them (RULES.md
    /// D900), or of rows that spilled, of a copy.
    ///
    /// # Errors
    ///
    /// As `rows`, and `read`'s.
    pub fn of_first<T>(&self, n: usize, read: impl FnOnce(&[Row]) -> Result<T>) -> Result<T> {
        let held = match &*lock_builtin(&self.of.rows) {
            Rescanned::Held(rows) => Some(Arc::clone(rows)),
            Rescanned::Spilled(..) => None,
        };
        match held {
            Some(rows) => read(rows.get(..n).unwrap_or(&rows)),
            None => read(&self.first(n)?),
        }
    }

    /// [ISO/IEC 9075-2:2023 §8.11 GR2] Whether no two of its rows are
    /// equal, of none with a null if `nulls_distinct` (`eval::unique`). The
    /// keys seen are kept in memory, or, of a result that spilled, in a bag of
    /// its database's work area, which spills too.
    ///
    /// # Errors
    ///
    /// As `rows`, or the work area's.
    pub fn unique(&self, nulls_distinct: bool) -> Result<bool> {
        let rows = self.rows()?;
        if self.of.spilled {
            let mut seen = Bag::new(Work::new(&self.of.db));
            return super::eval::unique(rows, nulls_distinct, &mut |key| seen.add_new(&key));
        }
        let mut seen = HashSet::new();
        super::eval::unique(rows, nulls_distinct, &mut |key| Ok(seen.insert(key)))
    }
}

/// \[DESIGN\] What runs the subqueries of the conditions evaluated.
pub trait Subqueries {
    /// The rows `subquery` gives when its outer references have `outer`, at
    /// most `limit` of them, if given.
    ///
    /// # Errors
    ///
    /// The subquery's own.
    fn rows(&self, subquery: &Subquery, outer: &[Value], limit: Option<usize>) -> Result<SubqueryRows>;

    /// [ISO/IEC 9075:1992 §3.3.4.1] What hears the warnings the conditions
    /// raise, the statement's, if any does (`error::Warnings`).
    fn warnings(&self) -> Option<&Warnings> {
        None
    }

    /// The value of the slot `index` of the kept plan its statement runs
    /// (`Expr::Dynamic`, RULES.md D610). A runner's is of its `Db`. By
    /// default it is none, as a plan with slots is then filled before it
    /// runs.
    fn slot(&self, _index: usize) -> Option<&Value> {
        None
    }

    /// The value of the outer reference `index` of the program's leaf it
    /// evaluates (`Expr::Outer`, RULES.md D610). By default it is none, as an
    /// outer reference is then bound to its value before it runs.
    fn outer(&self, _index: usize) -> Option<&Value> {
        None
    }

    /// The vector kernels its statement's batches run on (RULES.md D570). A
    /// runner's are as EXECUTOR.KERNELS chose them. By default they are the
    /// portable ones.
    fn vector_kernels(&self) -> &dyn crate::kernels::Kernels {
        &crate::kernels::Portable
    }

    /// [X3.135-1986 §5.14 GR5] Whether `value` matches `pattern`, `escape`
    /// its escape character if given, of a LIKE whose pattern is not a
    /// constant, as `value::like` says. By default its pattern is split each
    /// time. A runner's are split once each, for the statement
    /// (`value::LikePatterns`).
    ///
    /// # Errors
    ///
    /// As `value::like`.
    fn like(&self, value: &str, pattern: &str, escape: Option<char>) -> Result<bool> {
        crate::value::like(value, pattern, escape)
    }

    /// [ISO/IEC 9075-2:2023 §6.14 GR1, §9.35] The next value of `seq`. A
    /// runner's is drawn from its counter. By default it is none, as no
    /// value is drawn where no statement runs.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 by default, or a runner's, as `State::next_value`.
    fn next_value(&self, seq: &SequenceDesc) -> Result<Value> {
        Err(broken(&format!("NEXT VALUE FOR {} where no value is drawn", seq.name)))
    }

    /// Whether the statement has been canceled, or has run past its time,
    /// checked as each statement of a function's body that iterates
    /// repeats (RULES.md D44). By default it has not, as none runs.
    ///
    /// # Errors
    ///
    /// The cancellation's.
    fn interrupted(&self) -> Result<()> {
        Ok(())
    }

    /// \[EXTENSION\] The link of the debugger attached to the session the
    /// statement runs in, if one is (RULES.md D1005), or by default none.
    fn debugged(&self) -> Option<Arc<crate::debugger::Link>> {
        None
    }

    /// The database the statement runs in, if one does. GET DIAGNOSTICS in
    /// a function's body reads of it the names a condition gives.
    fn state(&self) -> Option<&Arc<State>> {
        None
    }

    /// The ranking statistics of index `index` (`CallContext`). A runner's
    /// are taken the first time they are asked for, and then the same
    /// snapshot for the rest of its statement. By default they are none.
    ///
    /// # Errors
    ///
    /// None by default.
    fn ranking_statistics(&self, _index: &str) -> Result<Option<Arc<dyn Statistics>>> {
        Ok(None)
    }

    /// \[DESIGN\] Where the database the statement runs in keeps temporary
    /// large objects (RULES.md D79), its state's, if one runs.
    fn temp_lobs(&self) -> Option<&dyn crate::value::lob::TempLobs> {
        self.state().map(|st| {
            let temp: &dyn crate::value::lob::TempLobs = &*st.temp_lobs;
            temp
        })
    }

    /// [ISO/IEC 9075-4:2006 draft §11.2] The value the function `i`, which
    /// possibly modifies SQL-data, returns of the parameters' values
    /// `values`, none if it returns none, run where an SQL-session runs
    /// its statements. By default none runs it.
    fn invoke_hosted(&self, _: &Invocation, _: Vec<Value>) -> Option<Result<Option<Value>>> {
        None
    }
}

/// Where no subquery can be. It refuses to run one (SQLCODE -910).
pub struct NoSubqueries;

impl Subqueries for NoSubqueries {
    fn rows(&self, _: &Subquery, _: &[Value], _: Option<usize>) -> Result<SubqueryRows> {
        Err(broken("a subquery where none can be run"))
    }
}

/// The key a subquery's rows are kept under, the subquery, by identity, and
/// its outer values as compared [X3.135-1986 §5.11 GR7].
type Run = (u64, Vec<NormKey>);

/// `v` as a run's key, a string as it is, since a subquery may tell apart
/// strings that compare equal, by a collation of NO PAD or CHAR_LENGTH.
fn exact_norm(v: &Value) -> NormKey {
    match v {
        Value::Char(s) => NormKey::Char(s.to_string()),
        Value::Null
        | Value::Exact(_)
        | Value::Approx(_)
        | Value::DecFloat(_)
        | Value::Binary(_)
        | Value::Lob(_)
        | Value::Bool(_)
        | Value::Datetime(_)
        | Value::Interval(_)
        | Value::Array(_)
        | Value::Multiset(_)
        | Value::Structured(_)
        | Value::Reference(_)
        | Value::Row(_)
        | Value::Json(_)
        | Value::Extension(_)
        | Value::Xml(_) => v.norm(),
    }
}

/// The rows of a decorrelated subquery, each with its subquery's columns
/// first, by the buckets of its key columns' values, in memory or in a
/// table of the spill area (`exec/join.rs`). Rows with a null key are
/// none's.
struct Keyed {
    how: Arc<Decorrelated>,
    rows: Mutex<Built>,
}

/// Whether a subquery was decorrelated.
#[derive(Default, Clone)]
enum Decorrelation {
    /// Not yet tried.
    #[default]
    Untried,
    /// It cannot be.
    Refused,
    /// Its rows by key.
    Keyed(Arc<Keyed>),
}

/// What the runner knows of a subquery, how many times it ran and whether
/// it was decorrelated.
#[derive(Default)]
struct Seen {
    runs: usize,
    decorrelation: Decorrelation,
    /// Its plan kept across its runs, or how far it is from one (RULES.md
    /// D675).
    planned: planned::Planned,
    /// The rows its decorrelated build would hold, estimated once asked
    /// (RULES.md D790).
    built_rows: Option<f64>,
}

/// \[DESIGN\] Runs subqueries for transaction `tx`, keeping their rows (see
/// the module's documentation), those of each run while what it keeps
/// fits the work area (`Runner::keep`).
pub struct Runner {
    db: Db,
    /// The kernels its batches run on, as EXECUTOR.KERNELS chose them as
    /// it began (RULES.md D570).
    kernels: Arc<dyn crate::kernels::Kernels>,
    tx: TxId,
    done: RefCell<HashMap<Run, SubqueryRows>>,
    /// The bytes `done` holds, its keys and entries, the rows held in
    /// memory, and the areas of those that spilled.
    kept: Cell<usize>,
    seen: RefCell<HashMap<u64, Seen>>,
    /// Its transaction's session's, whose warnings it hears, found the
    /// first time one is raised.
    stop: OnceCell<Option<Arc<Stop>>>,
    /// The patterns of its LIKEs not of constants, each split once.
    patterns: RefCell<LikePatterns>,
    /// The plans made ahead of its subqueries with no outer reference
    /// (RULES.md D1129).
    ready: RefCell<HashMap<u64, Plan>>,
    /// The ranking statistics of each index asked for, each taken once
    /// (RULES.md D87).
    ranked: RefCell<HashMap<String, Option<Arc<dyn Statistics>>>>,
}

impl Runner {
    /// The database it runs in, and the transaction it runs for.
    pub(in crate::exec) fn running(&self) -> (&Db, TxId) {
        (&self.db, self.tx)
    }

    /// The kernels its database's batches run on (RULES.md D354).
    pub(crate) fn kernels(&self) -> &dyn crate::kernels::Kernels {
        &*self.kernels
    }

    /// A runner for transaction `tx` in `db`.
    pub fn new(db: &(impl Opening + ?Sized), tx: TxId) -> Runner {
        let (done, seen) = (RefCell::new(HashMap::new()), RefCell::new(HashMap::new()));
        let db = db.opening().into_owned();
        Runner {
            kernels: crate::db::kernels::chosen(&db),
            db,
            tx,
            done,
            kept: Cell::new(0),
            seen,
            stop: OnceCell::new(),
            patterns: RefCell::default(),
            ready: RefCell::default(),
            ranked: RefCell::default(),
        }
    }

    /// The rows of `plan`, optimized and planned.
    fn run(&self, plan: LogicalPlan) -> RowIter {
        let seen = crate::physical::Seen::default();
        let (optimized, _) = self.db.optimizer.optimize(plan, &RuleContext { db: &self.db, seen: &seen });
        execute(PhysicalPlanner::new(&self.db).plan_seeing(&optimized, Some(&seen)), &self.db, self.tx)
    }

    /// The rows of `subquery`, at `at`, by key, once it ran
    /// EXECUTOR.DECORRELATE_AFTER_RUNS times, if it can be decorrelated.
    /// This run is counted.
    fn keyed(&self, subquery: &Subquery, at: u64) -> Result<Option<Arc<Keyed>>> {
        let runs = {
            let mut seen = self.seen.borrow_mut();
            let s = seen.entry(at).or_default();
            match &s.decorrelation {
                Decorrelation::Keyed(keyed) => return Ok(Some(Arc::clone(keyed))),
                Decorrelation::Refused => return Ok(None),
                Decorrelation::Untried => {}
            }
            s.runs = s.runs.saturating_add(1);
            s.runs
        };
        if runs <= self.db.settings.count(crate::settings::DECORRELATE_AFTER_RUNS) {
            return Ok(None);
        }
        let how = self.decorrelation_of(subquery, at);
        if how.as_ref().is_some_and(|how| self.probes_pay(at, runs, how)) {
            return Ok(None);
        }
        let keyed = match how {
            None => None,
            Some(how) => {
                // Its key columns follow its own, each equal to an outer slot's value.
                let keys = (0..how.slots.len()).map(|n| JoinKey { left: n, right: how.width.saturating_add(n), nulls: false }).collect();
                let rows = self.run_once(how.plan.clone(), true);
                let Right::Held(rows) = Built::of(rows, keys, (&mut Work::of(&self.db, self.tx), Full::Table))? else {
                    return Err(broken("a subquery's rows were partitioned"));
                };
                Some(Arc::new(Keyed { how, rows: Mutex::new(rows) }))
            }
        };
        let decorrelation = keyed.as_ref().map_or(Decorrelation::Refused, |k| Decorrelation::Keyed(Arc::clone(k)));
        self.seen.borrow_mut().entry(at).or_default().decorrelation = decorrelation;
        Ok(keyed)
    }

    /// The rows `rows`, at most `limit`, in memory or spilled.
    fn gathered(&self, rows: RowIter, limit: Option<usize>) -> Result<SubqueryRows> {
        let rows: RowIter = match limit {
            Some(n) => Box::new(rows.take(n)),
            None => rows,
        };
        let (rows, _) = Rescanned::of(rows, &mut Work::of(&self.db, self.tx))?;
        Ok(SubqueryRows::of(rows, &self.db))
    }

    /// Keeps `found`, the rows of the run `key`, of outer values `outer`,
    /// if what is kept fits the work area, counting the key, its entry and
    /// the rows held in memory twice, as a comparison with them makes as
    /// much again of them (`subquery/quantified.rs`). Rows that spilled
    /// count as a whole work area, so with outer values they are never
    /// kept. The rows of a subquery with no outer references are kept
    /// whatever they hold, as they are its only run. That is one for each
    /// subquery of the statement, as each of its operators has a work area
    /// of its own.
    fn keep(&self, key: Run, outer: &[Value], found: &SubqueryRows) {
        let limit = crate::settings::held_bytes(self.db.settings.get(crate::settings::MEMORY_WORK_BYTES));
        let rows = if found.of.spilled { limit } else { lock_builtin(&found.of.rows).held_bytes().saturating_mul(2) };
        let held = outer.iter().fold(0usize, |sum, v| sum.saturating_add(heap_bytes(v)));
        let of_key = outer.len().saturating_mul(size_of::<NormKey>()).saturating_add(held).saturating_add(ENTRY_BYTES);
        let bytes = rows.saturating_add(of_key).saturating_add(size_of::<SubqueryRows>());
        let kept = self.kept.get().saturating_add(bytes);
        if !outer.is_empty() && kept > limit {
            return;
        }
        self.kept.set(kept);
        self.done.borrow_mut().insert(key, found.clone());
    }
}

/// The rows of a decorrelated subquery for `outer` values, those whose key
/// columns equal the values of their slots, at most `limit`, or none if
/// one is null [X3.135-1986 §5.11 GR2]. Gathered as they are read from `keyed`, in
/// memory until they outgrow `work`, then in a run of its area.
fn rows_for(keyed: &Keyed, outer: &[Value], (limit, work): (Option<usize>, &mut Work)) -> Result<Rescanned> {
    let none = || Ok(Rescanned::Held(Arc::new(Vec::new())));
    let values: Option<Vec<&Value>> = keyed.how.slots.iter().map(|&slot| outer.get(slot)).collect();
    let Some(values) = values else { return none() };
    let Some(key) = values.iter().map(|v| bucket(v)).collect::<Option<Vec<Bucket>>>() else { return none() };
    let equal = |row: &Row| {
        let columns = row.get(keyed.how.width..).unwrap_or_default();
        columns.len() == values.len() && columns.iter().zip(&values).all(|(c, v)| compare(c, v) == Some(Ordering::Equal))
    };
    let width = keyed.how.width;
    let built = lock_builtin(&keyed.rows);
    let found = built.bucket_rows(&key)?.filter_map(|r| match r {
        Ok(row) => equal(&row).then(|| Ok(row.get(..width).unwrap_or_default().to_vec())),
        Err(e) => Some(Err(e)),
    });
    Ok(Rescanned::of(found.take(limit.unwrap_or(usize::MAX)), work)?.0)
}

impl Subqueries for Runner {
    fn vector_kernels(&self) -> &dyn crate::kernels::Kernels {
        self.kernels()
    }
    fn rows(&self, subquery: &Subquery, outer: &[Value], limit: Option<usize>) -> Result<SubqueryRows> {
        let at = subquery.id();
        let key = (at, outer.iter().map(exact_norm).collect());
        if let Some(rows) = self.done.borrow().get(&key) {
            return Ok(rows.clone());
        }
        let found = match self.keyed(subquery, at)? {
            Some(keyed) => SubqueryRows::of(rows_for(&keyed, outer, (limit, &mut Work::of(&self.db, self.tx)))?, &self.db),
            // By its plan kept as a point read, if it is one (RULES.md D900).
            None => match self.pointed(subquery, outer, limit)? {
                Some(read) => read,
                None => self.gathered(self.per_run(subquery, outer, limit), limit)?,
            },
        };
        // Kept while what is kept fits the work area, and past that, run again
        // for each set of outer values.
        self.keep(key, outer, &found);
        Ok(found)
    }

    fn slot(&self, index: usize) -> Option<&Value> {
        self.db.slots().and_then(|slots| slots.get(index))
    }

    fn warnings(&self) -> Option<&Warnings> {
        self.stop.get_or_init(|| self.db.tx.stop_of(self.tx)).as_deref().map(Stop::warnings)
    }

    /// Each pattern split once, held for the runner's statement.
    fn like(&self, value: &str, pattern: &str, escape: Option<char>) -> Result<bool> {
        match self.patterns.try_borrow_mut() {
            Ok(mut patterns) => patterns.matches(value, pattern, escape),
            Err(_) => crate::value::like(value, pattern, escape),
        }
    }

    /// Drawn from its counter, which every snapshot shares.
    fn next_value(&self, seq: &SequenceDesc) -> Result<Value> {
        self.db.next_value(seq)
    }

    fn interrupted(&self) -> Result<()> {
        self.stop.get_or_init(|| self.db.tx.stop_of(self.tx)).as_deref().map_or(Ok(()), Stop::check)
    }

    fn debugged(&self) -> Option<Arc<crate::debugger::Link>> {
        self.stop.get_or_init(|| self.db.tx.stop_of(self.tx)).as_deref().and_then(|s| s.debugged().link())
    }

    fn state(&self) -> Option<&Arc<State>> {
        Some(&self.db)
    }

    fn ranking_statistics(&self, index: &str) -> Result<Option<Arc<dyn Statistics>>> {
        if let Some(taken) = self.ranked.borrow().get(index) {
            return Ok(taken.clone());
        }
        // An index dropped since the statement was bound ranks nothing.
        // [EXTENSION] of a partitioned table's index, or one it made, its
        // partitions' indexes' together (RULES.md D158).
        let template = crate::catalog::template_of(index).unwrap_or(index);
        let taken = if self.db.template(template).is_some() {
            self.db.template_statistics(template)?
        } else {
            match self.db.index_of(index) {
                Ok(ix) => Arc::clone(ix).ranking_statistics()?,
                Err(_) => None,
            }
        };
        let taken = self.db.as_shipped(index, taken);
        self.ranked.borrow_mut().insert(index.to_owned(), taken.clone());
        Ok(taken)
    }
}

// Unit tests of the guard where no subquery can be (RULES.md R-TEST-2
// robustness).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::QualifiedName;
    use crate::logical::LogicalPlan;

    /// Verifies: [DESIGN] where no subquery can be run, running one reports
    /// SQLCODE -910 instead of a panic.
    #[test]
    fn no_subqueries_refuses_to_run_one() {
        let table = QualifiedName { auth: "A".into(), ident: "T".into() };
        let s = Subquery::new(LogicalPlan::Scan { table, names: vec![], needed: vec![], located: false }, vec![]);
        assert_eq!(NoSubqueries.rows(&s, &[], None).err().map(|e| e.code), Some(crate::error::Code::Api));
    }
}
