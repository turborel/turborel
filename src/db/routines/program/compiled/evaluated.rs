//! \[DESIGN\] The values of a compiled program evaluated, and the
//! statements that assign them (RULES.md D841). These are the assignment
//! statement [ISO/IEC 9075-4:2006 draft §14.5], SELECT INTO [ISO/IEC
//! 9075-2:2023 §14.7], and the items of SIGNAL and RESIGNAL [ISO/IEC
//! 9075-4:2006 draft §17.2, §17.3]. Each is evaluated and assigned as the
//! interpreter does it (`exec/program/leaves.rs`).

use std::sync::Arc;

use super::super::super::kept::point_of;
use super::code::{Assign, Into, Signal};
use super::run::{Exec, Stop};
use super::valued::{Queried, RowOf, Store, Stores, Valued, stored};
use crate::ast::ParameterSpecification;
use crate::db::{Completion, assign_targets};
use crate::error::{Code, Result, SqlError, fail};
use crate::exec::{Framed, Host, RangeAt, assign_target, eval, item_text, raised};
use crate::logical::{Expr, Target};
use crate::storage::Row;
use crate::value::Value;

impl Exec<'_> {
    /// The rows `v` gives over the frame, at most `limit` if given.
    ///
    /// # Errors
    ///
    /// The leaf's, or a lock's.
    pub(super) fn rows(&self, v: &Valued, limit: Option<usize>) -> Result<Vec<Row>> {
        match v {
            Valued::Row(r) => self.row_of(r).map(|row| vec![row]),
            Valued::Query(q) => self.queried(q, limit),
            Valued::General(leaf) => self.host.rows(leaf, self.frame, limit),
        }
    }

    /// The value of `v`. It is the first column of its row, or the null
    /// value if it has none.
    pub(super) fn value(&self, v: &Valued) -> Result<Value> {
        // A row of one value read straight over the frame is that value,
        // with no row made of it (RULES.md D913).
        if let Valued::Row(r) = v
            && let Some(([only], frame)) = self.direct(r)
        {
            let framed = Framed { inner: &self.hosted, frame, outer: &[] };
            return eval(only, &Row::new(), &framed).map_err(|e| e.or_at(r.at));
        }
        Ok(self.rows(v, Some(1))?.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or(Value::Null))
    }

    /// Whether `v`, a condition, is true, so neither false nor unknown.
    pub(super) fn truth(&self, v: &Valued) -> Result<bool> {
        Ok(matches!(self.value(v)?, Value::Bool(true)))
    }

    /// The values the leaf's outer expressions `outer` take over the frame.
    fn outer_values(&self, outer: &[Expr]) -> Result<Vec<Value>> {
        let framed = Framed { inner: &self.hosted, frame: self.frame.dynamic_values(), outer: &[] };
        let none = Row::new();
        outer.iter().map(|e| eval(e, &none, &framed)).collect()
    }

    /// The row of `r` written over the frame's slots and the frame, if it
    /// has one and each slot it reads holds a value of its type now
    /// (RULES.md D913).
    fn direct<'r>(&'r self, r: &'r RowOf) -> Option<(&'r [Expr], &'r [Value])> {
        let frame = self.frame.dynamic_values();
        r.direct.as_ref().filter(|d| d.holds(frame)).map(|d| (d.row.as_slice(), frame))
    }

    /// The row of values `r`, evaluated where it is.
    pub(super) fn row_of(&self, r: &RowOf) -> Result<Row> {
        if let Some((row, frame)) = self.direct(r) {
            let framed = Framed { inner: &self.hosted, frame, outer: &[] };
            let none = Row::new();
            return row.iter().map(|e| eval(e, &none, &framed)).collect::<Result<Row>>().map_err(|e| e.or_at(r.at));
        }
        let evaluated = || {
            let outer = self.outer_values(&r.outer)?;
            let framed = Framed { inner: &self.hosted, frame: self.frame.dynamic_values(), outer: &outer };
            let none = Row::new();
            r.row.iter().map(|e| eval(e, &none, &framed)).collect::<Result<Row>>()
        };
        evaluated().map_err(|e| e.or_at(r.at))
    }

    /// The rows of the query `q`. They are read by its point read once it
    /// plans to one, or by the direct range read of the plan it keeps once
    /// it keeps one. Its tables are then locked and its snapshot taken as
    /// the session does for a leaf. Else the session runs it.
    fn queried(&self, q: &Queried, limit: Option<usize>) -> Result<Vec<Row>> {
        let st = self.cx.st;
        let point = q.point.get_or_init(|| point_of(st, &q.leaf));
        let Some(read) = point.as_ref().and_then(|p| p.point(st)) else {
            return match self.ranged(q, limit)? {
                Some(found) => Ok(found),
                None => self.host.rows(&q.leaf, self.frame, limit),
            };
        };
        self.reading(q)?;
        let found = self.outer_values(&q.leaf.query.outer).and_then(|outer| read.read(st, self.cx.tx.id, &outer));
        Ok(found.map_err(|e| e.or_at(q.leaf.at))?.into_iter().take(limit.unwrap_or(usize::MAX)).collect())
    }

    /// Readies `q` to be read where its plan is kept. Its snapshot is taken
    /// and its tables locked, as the session does for a leaf.
    fn reading(&self, q: &Queried) -> Result<()> {
        self.host.fresh(self.cx.tx)?;
        for (t, needed) in &q.reads {
            self.cx.st.read_lock_of(self.cx.tx, (t, *needed))?;
        }
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D930) The rows of the query `q` by the direct
    /// range read of the plan its program keeps of it, if it keeps one that
    /// is such a read. That is the plan the interpreted run would open,
    /// read where it is. None if it keeps none yet, or if these values do
    /// not read so. The session then runs it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned. The read's errors.
    fn ranged(&self, q: &Queried, limit: Option<usize>) -> Result<Option<Vec<Row>>> {
        let st = self.cx.st;
        // A lock poisoned is reported, and nothing is kept, so the next run
        // asks again.
        let plans = match q.plans.get() {
            Some(plans) => plans,
            None => {
                let made = self.kept.leaves.of(st, &q.leaf)?;
                q.plans.get_or_init(|| made)
            }
        };
        let Some(plan) = plans.as_ref().and_then(|plans| plans.get(&q.leaf.query.id())) else { return Ok(None) };
        let Some(kept) = plan.fixed(st)? else { return Ok(None) };
        let Some(range) = kept.range(st) else { return Ok(None) };
        self.reading(q)?;
        let read = || {
            let outer = self.outer_values(&q.leaf.query.outer)?;
            let framed = Framed { inner: &self.hosted, frame: &outer, outer: &[] };
            range.rows(&RangeAt { st, tx: self.cx.tx.id, values: &outer, subqueries: &framed }, limit)
        };
        read().map_err(|e| e.or_at(q.leaf.at))
    }

    /// [ISO/IEC 9075-4:2006 draft §14.5] The assignment statement `a`. Its
    /// source's row is the one a query gives, or null values if it gives
    /// none. Each value is assigned to its target in turn.
    ///
    /// # Errors
    ///
    /// SQLSTATE 21000 if its subquery gives more than one row. The store
    /// assignment's.
    pub(super) fn assignment(&mut self, a: &Assign) -> Result<Completion> {
        if let Some(append) = &a.append
            && let Some(done) = self.appended(a, append)?
        {
            return Ok(done);
        }
        let row = match &a.source {
            None => vec![Value::Null; a.targets.len()],
            Some(Valued::Row(r)) => self.row_of(r)?,
            Some(source) => match self.rows(source, Some(2))?.as_mut_slice() {
                [] => vec![Value::Null; a.targets.len()],
                [row] => std::mem::take(row),
                [_, _, ..] => {
                    return fail(
                        Code::Cardinality,
                        "[ISO/IEC 9075:1992 §7.11 GR1; ISO/IEC 9075-4:2006 draft §14.5 SR1f] the assigned row's subquery gives more than one row",
                    );
                }
            },
        };
        self.frame.set_routine(Arc::clone(&a.scope));
        for ((target, store), value) in a.targets.iter().zip(&a.stores.0).zip(row) {
            self.assign_one(target, store, value).map_err(|e| e.or_at(target.spec.at).or_at(a.at))?;
        }
        Ok(Completion::Success)
    }

    /// `value` assigned to `target`, in its slot if `store` is one.
    fn assign_one(&mut self, target: &Target, store: &Store, value: Value) -> Result<()> {
        match store {
            Store::Slot { at, data_type, written } => {
                let value = stored(value, (data_type, *written))?;
                self.frame.set_slot(*at, value)
            }
            Store::General => assign_target(target, value, self.frame),
        }
    }

    /// [ISO/IEC 9075-2:2023 §14.7] SELECT INTO `i`. Of no row it gives no
    /// data, its targets not assigned [GR2]. Of one, its values are
    /// assigned to them.
    ///
    /// # Errors
    ///
    /// SQLSTATE 21000 of more than one row. The assignment's.
    pub(super) fn select_into(&mut self, i: &Into) -> Result<Completion> {
        let mut found = self.rows(&i.query, Some(2))?;
        match found.as_mut_slice() {
            [] => Ok(Completion::NoData),
            [row] => {
                self.host.present(row);
                self.frame.set_routine(Arc::clone(&i.scope));
                let row = std::mem::take(row);
                store_row(self.frame, row, (&i.targets, &i.stores))
            }
            [_, _, ..] => fail(Code::Cardinality, "[X3.135-1986 §8.10 GR2] the result has more than one row"),
        }
    }

    /// [§17.2, §17.3] The condition SIGNAL or RESIGNAL `s` raises.
    pub(super) fn signal(&mut self, s: &Signal) -> std::result::Result<SqlError, Stop> {
        let mut items = Vec::with_capacity(s.items.len());
        for ((item, _), value) in s.signal.items.iter().zip(&s.items) {
            let value = self.value(value).map_err(Stop::Raised)?;
            items.push((item.name(), item_text(value)));
        }
        raised(&s.signal, items, self.handling.last()).map_err(Stop::Raised)
    }
}

/// [X3.135-1986 §8.10 GR8, GR9] `row`, a SELECT INTO's, assigned to its
/// targets `specs`, in their slots where `stores` has them. Gives the
/// warning the assignment raised, if one.
///
/// # Errors
///
/// The assignment's, at the target.
pub(super) fn store_row(
    frame: &mut crate::params::Params,
    row: Row,
    (specs, stores): (&[ParameterSpecification], &Stores),
) -> Result<Completion> {
    if !stores.all_slots() {
        return assign_targets(&row, specs, frame, "X3.135-1986 §8.10 GR8", "X3.135-1986 §8.10 GR9");
    }
    for (value, store) in row.into_iter().zip(&stores.0) {
        if let Store::Slot { at, data_type, written } = store {
            let value = stored(value, (data_type, *written))?;
            frame.set_slot(*at, value)?;
        }
    }
    Ok(Completion::Success)
}
