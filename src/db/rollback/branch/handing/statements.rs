//! \[EXTENSION\] (RULES.md D3790, D3793) The statements that hand a range's
//! keys off, run by the database's owner or a holder of OPERATOR outside
//! a transaction, on any node of a spanning database. Each comes to one
//! hand-off, run at the writer of the range giving keys (`Hand::Give`).
//!
//! BOUND gives a range never given bounds every key, so a database of one
//! range spans ranges. SPLIT gives the keys of a range from a key up to a
//! range made new for it, which takes the range's catalog first. MERGE
//! gives every key of a range to the range next to it, or to one made
//! new. MOVE BOUNDARY moves the boundary of a range nearer the key to it:
//! a key past its least moves its upper boundary, the range above giving
//! it keys or it giving them to that range; a key below its least moves
//! its lower boundary down, the range below giving it the keys between.
//! A key is that of a table's row whose primary key's first columns hold
//! the values written, cast to their types, the rest least.

use super::control::Control;
use super::refused;
use crate::ast::{Literal, RangeAction, RangeKey};
use crate::db::{Database, Session, State};
use crate::error::Result;
use crate::span::keys::row_key;
use crate::span::{Bounds, Interval, Ranger};
use crate::value::Value;

impl Session {
    /// \[EXTENSION\] Runs `action` on `range` (RULES.md D3793).
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if the database spans no ranges, a range named has no
    /// bounds where the action needs them, or the key is no key of the
    /// range's to hand off. SQLCODE -919 if a range's writer cannot be
    /// reached. The hand-off's.
    pub(in crate::db) fn hand_range(&self, range: u64, action: &RangeAction) -> Result<()> {
        let st = self.db.snapshot()?;
        let ranger = st.jobs.ranging().get().ok_or_else(|| refused("the database spans no ranges"))?;
        let at = Ranges { db: &self.db, ranger: &*ranger, st: &st };
        match action {
            RangeAction::Bound => at.bound(range),
            RangeAction::Split(key, into) => {
                let key = self.range_key(&st, key)?;
                let b = at.bounds(range)?;
                if key.as_slice() <= b.keys.low.as_slice() || !b.holds(&key) {
                    return Err(refused("a split's key is one of the range's own past its least"));
                }
                at.give(range, *into, Interval { low: key, high: b.keys.high })
            }
            RangeAction::Merge(into) => at.give(range, *into, at.bounds(range)?.keys),
            RangeAction::Move(key) => {
                let key = self.range_key(&st, key)?;
                at.moved(&at.bounds(range)?, key)
            }
        }
    }

    /// The key `key` writes, of a table that spans ranges.
    fn range_key(&self, st: &State, key: &RangeKey) -> Result<Vec<u8>> {
        let name = crate::binder::qualify(&key.table, &self.default_schema());
        let desc =
            st.catalog.table(&name).filter(|t| t.span != 0).ok_or_else(|| {
                refused(&format!("{}.{} is no table spanning ranges, so it names no key of a range", name.auth, name.ident))
            })?;
        let columns = desc.primary_key().unwrap_or_default();
        if key.values.len() > columns.len() {
            return Err(refused("a range's key names values of its table's primary key, at most one a column"));
        }
        let zone = self.now.get().zone;
        let mut values = Vec::with_capacity(key.values.len());
        let mut types = Vec::with_capacity(key.values.len());
        for (literal, column) in key.values.iter().zip(columns.iter()) {
            let data_type = desc.columns.get(*column).map(|c| c.data_type.clone()).ok_or_else(|| refused("a key's column is gone"))?;
            values.push(crate::value::cast::cast(value(literal, zone), &data_type)?);
            types.push(data_type);
        }
        row_key(desc.span, &values, &types)
    }
}

/// The value of `literal`, a datetime of displacement `zone` if it writes
/// none.
fn value(literal: &Literal, zone: i16) -> Value {
    match literal {
        Literal::Character(s) => Value::Char(s.clone().into()),
        Literal::Exact(d) => Value::Exact(*d),
        Literal::Approximate(f) => Value::Approx(*f),
        Literal::Binary(b) => Value::Binary(b.clone()),
        Literal::Datetime(w) => crate::binder::datetime_literal(w, zone),
        Literal::Interval(i) => Value::Interval(*i),
        Literal::Boolean(b) => b.map_or(Value::Null, Value::Bool),
    }
}

/// \[EXTENSION\] The ranges a statement reaches, through `ranger`.
struct Ranges<'a> {
    db: &'a Database,
    ranger: &'a dyn Ranger,
    st: &'a State,
}

impl Ranges<'_> {
    /// The bounds of `range`.
    fn bounds(&self, range: u64) -> Result<Bounds> {
        let bounds = if range == self.ranger.own() { self.db.resumed_bounds()? } else { self.control(range)?.bounds()? };
        bounds.ok_or_else(|| refused(&format!("range {range} was given no bounds")))
    }

    /// A link to the writer of `range`.
    fn control(&self, range: u64) -> Result<Control> {
        Control::open(self.ranger, range, self.st.types.clone())
    }

    /// Has `source` give `keys` to `to`, at the source's writer.
    fn give(&self, source: u64, to: u64, keys: Interval) -> Result<()> {
        if to == source {
            return Err(refused("a range hands its keys to another range"));
        }
        if source == self.ranger.own() { self.db.give_keys(to, keys) } else { self.control(source)?.give(to, keys) }
    }

    /// Gives `range` every key, if it was given no bounds; does nothing if
    /// it holds every key already.
    fn bound(&self, range: u64) -> Result<()> {
        let every = Bounds::serving(range, Interval::every(), (0, 0));
        let (control, now) = if range == self.ranger.own() {
            (None, self.db.span_bounds())
        } else {
            let control = self.control(range)?;
            let now = control.bounds()?;
            (Some(control), now)
        };
        match now {
            Some(held) if held == every => Ok(()),
            Some(_) => Err(refused(&format!("range {range} holds bounds already, which only a hand-off changes"))),
            None => control.map_or_else(|| self.db.set_span_bounds(every.clone()), |c| c.set(every.clone())),
        }
    }

    /// Moves the boundary of `of`'s range nearer `key` to it.
    fn moved(&self, of: &Bounds, key: Vec<u8>) -> Result<()> {
        let low = of.keys.low.clone();
        if key.as_slice() < low.as_slice() {
            let below = self.bounds(of.below)?;
            if !below.keys.holds(&key) {
                return Err(refused("a boundary moves only past the keys of the range next to it"));
            }
            return self.give(below.range, of.range, Interval { low: key, high: Some(low) });
        }
        if key == low {
            return Ok(());
        }
        match of.keys.high.clone() {
            Some(high) if key == high => Ok(()),
            Some(high) if key > high => {
                let above = self.bounds(of.above)?;
                if !above.keys.holds(&key) {
                    return Err(refused("a boundary moves only past the keys of the range next to it"));
                }
                self.give(above.range, of.range, Interval { low: high, high: Some(key) })
            }
            high => self.give(of.range, of.above, Interval { low: key, high }),
        }
    }
}
