//! \[DESIGN\] (RULES.md D1507) An index scan's probe in a part's bytes, as
//! its statement's values placed it. Each comparison is an operator u8 (0
//! =, 1 <>, 2 <, 3 >, 4 <=, 5 >=) and a value. A probe of a function's
//! call or of an XML index keeps its part home, as it calls a plug-in or
//! an index's own query.
//!
//! ```text
//! probe: 0 every entry | 1 columns (count u32, each: position u32, a
//!        comparison) | 2 compare (a comparison) | 3 prefix (values (count
//!        u32, each a value), then 0, or 1 and a comparison) | 4 range
//!        (values, low comparison, high comparison)
//! ```

use super::{Writer, flag, position};
use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::index::{ColumnComparison, Probe};
use crate::value::codec::value;
use crate::value::{CompOp, Value};

const ALL: u8 = 0;
const COLUMNS: u8 = 1;
const COMPARE: u8 = 2;
const PREFIX: u8 = 3;
const RANGE: u8 = 4;

impl Writer<'_> {
    /// Writes `probe`. None if a member cannot probe so alone.
    pub(super) fn probe(&mut self, probe: &Probe) -> Option<()> {
        match probe {
            Probe::All => self.out.put_u8(ALL),
            Probe::Columns(each) => {
                self.out.put_u8(COLUMNS);
                self.count(each.len())?;
                for c in each {
                    self.position(c.column)?;
                    self.comparison(c.op, &c.value)?;
                }
            }
            Probe::Compare { op, value } => {
                self.out.put_u8(COMPARE);
                self.comparison(*op, value)?;
            }
            Probe::Prefix { equal, then } => {
                self.out.put_u8(PREFIX);
                self.values(equal)?;
                self.flag(then.is_some());
                if let Some((op, value)) = then {
                    self.comparison(*op, value)?;
                }
            }
            Probe::Range { equal, low, high } => {
                self.out.put_u8(RANGE);
                self.values(equal)?;
                self.comparison(low.0, &low.1)?;
                self.comparison(high.0, &high.1)?;
            }
            Probe::Predicate { .. } | Probe::Xml(_) => return None,
        }
        Some(())
    }

    /// Writes a comparison with `value` by `op`.
    fn comparison(&mut self, op: CompOp, value: &Value) -> Option<()> {
        self.out.put_u8(op_tag(op));
        self.value(value)
    }

    /// Writes `values`, their count first.
    fn values(&mut self, values: &[Value]) -> Option<()> {
        self.count(values.len())?;
        values.iter().try_for_each(|v| self.value(v))
    }
}

/// The tag of a comparison operator.
pub(in crate::spread::fragment) fn op_tag(op: CompOp) -> u8 {
    match op {
        CompOp::Eq => 0,
        CompOp::Ne => 1,
        CompOp::Lt => 2,
        CompOp::Gt => 3,
        CompOp::Le => 4,
        CompOp::Ge => 5,
    }
}

/// The comparison operator `r` holds next.
pub(in crate::spread::fragment) fn op(r: &mut Reader<'_>) -> Result<CompOp> {
    Ok(match r.u8()? {
        0 => CompOp::Eq,
        1 => CompOp::Ne,
        2 => CompOp::Lt,
        3 => CompOp::Gt,
        4 => CompOp::Le,
        5 => CompOp::Ge,
        tag => return Err(r.corrupt(&format!("no comparison has operator {tag}"))),
    })
}

/// The probe `r` holds next, as `Writer::probe` wrote it.
pub(super) fn probe(r: &mut Reader<'_>) -> Result<Probe> {
    Ok(match r.u8()? {
        ALL => Probe::All,
        COLUMNS => {
            let mut each = Vec::new();
            for _ in 0..r.u32()? {
                let column = position(r)?;
                let (op, value) = comparison(r)?;
                each.push(ColumnComparison { column, op, value });
            }
            Probe::Columns(each)
        }
        COMPARE => {
            let (op, value) = comparison(r)?;
            Probe::Compare { op, value }
        }
        PREFIX => {
            let equal = values(r)?;
            let then = if flag(r)? { Some(comparison(r)?) } else { None };
            Probe::Prefix { equal, then }
        }
        RANGE => {
            let equal = values(r)?;
            let (low, high) = (Box::new(comparison(r)?), Box::new(comparison(r)?));
            Probe::Range { equal, low, high }
        }
        tag => return Err(r.corrupt(&format!("no probe has tag {tag}"))),
    })
}

/// A comparison's operator and value.
fn comparison(r: &mut Reader<'_>) -> Result<(CompOp, Value)> {
    Ok((op(r)?, value(r)?))
}

/// Values, their count first.
fn values(r: &mut Reader<'_>) -> Result<Vec<Value>> {
    let mut values = Vec::new();
    for _ in 0..r.u32()? {
        values.push(value(r)?);
    }
    Ok(values)
}
