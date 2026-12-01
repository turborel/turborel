//! \[DESIGN\] (RULES.md D1579) A nearest read in a part's bytes, the whole
//! of its part, its measure and condition written as a filter's are, so
//! their slots go placed with its statement's values. A read of a score
//! keeps its part home, as the member's statistics of its index's terms
//! need not be those its statement saw here.
//!
//! What order its index cuts it in is not sent, as the member cuts where
//! it is told.
//!
//! ```text
//! 11 nearest: table name, index (str), position u32, method (str),
//!             columns (count u32, each u32), located u8, width u32,
//!             measure (an expr), descending u8, condition (0, or 1 and a
//!             cond), first u64, detail (str), cost f64, rows f64,
//!             approximate (0, or 1, metric (str), accuracy (0, or 1 and
//!             u8), search list, beam width and probes (each 0, or 1 and
//!             u32), strategy u8 (0 pre, 1 in, 2 post), selectivity f64,
//!             fallback u8), scale (0, or 1, from f64, to f64)
//! ```

use super::{Reading, Writer, flag, float, position, positions, row_count};
use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::logical::{SearchTarget, Strategy};
use crate::physical::{ApproximateRead, NearestRead, Plan};
use crate::spread::fragment::missing;

/// The tag of a nearest read.
pub(super) const NEAREST: u8 = 11;

impl Writer<'_> {
    /// Writes `read`. None if a member cannot read it alone.
    pub(super) fn nearest(&mut self, read: &NearestRead) -> Option<()> {
        if read.descending && read.query().is_some_and(|q| q.function.0.ranks()) {
            return None;
        }
        self.out.put_u8(NEAREST);
        crate::catalog::codec::put_name(self.out, &read.table);
        self.out.put_str(&read.index);
        self.position(read.position)?;
        self.out.put_str(&read.method);
        self.positions(&read.columns)?;
        self.flag(read.located);
        self.position(read.width)?;
        self.expr(&read.measure, 1)?;
        self.flag(read.descending);
        self.flag(read.condition.is_some());
        if let Some(condition) = &read.condition {
            self.cond(condition, 1)?;
        }
        self.out.put_u64(u64::try_from(read.first).ok()?);
        self.out.put_str(&read.detail);
        self.float(read.cost);
        self.float(read.rows);
        self.flag(read.approximate.is_some());
        if let Some(approximate) = &read.approximate {
            self.approximate(approximate);
        }
        self.flag(read.scale.is_some());
        if let Some((from, to)) = read.scale {
            self.float(from);
            self.float(to);
        }
        Some(())
    }

    /// Writes what an approximate read asks.
    fn approximate(&mut self, approximate: &ApproximateRead) {
        self.out.put_str(&approximate.metric);
        let target = &approximate.target;
        self.flag(target.accuracy.is_some());
        if let Some(accuracy) = target.accuracy {
            self.out.put_u8(accuracy);
        }
        for asked in [target.search_list, target.beam_width, target.probes] {
            self.flag(asked.is_some());
            if let Some(asked) = asked {
                self.out.put_u32(asked);
            }
        }
        self.out.put_u8(match approximate.strategy {
            Strategy::Pre => 0,
            Strategy::In => 1,
            Strategy::Post => 2,
        });
        self.float(approximate.selectivity);
        self.flag(approximate.fallback);
    }
}

impl Reading<'_> {
    /// A nearest read, as `Writer::nearest` wrote it.
    pub(super) fn nearest(&mut self, r: &mut Reader<'_>) -> Result<Plan> {
        let (table, index, position_of) = (self.table(r)?, r.str()?, position(r)?);
        if self.db.catalog.index(&index).is_none_or(|ix| ix.table != table) {
            return Err(missing(&format!("index {index} of the table {table}")));
        }
        let (method, columns, located, width) = (r.str()?, positions(r)?, flag(r)?, position(r)?);
        let (measure, descending) = (self.expr(r, 1)?, flag(r)?);
        let condition = if flag(r)? { Some(self.cond(r, 1)?) } else { None };
        let (first, detail, cost, rows) = (row_count(r)?, r.str()?, float(r)?, float(r)?);
        let approximate = if flag(r)? { Some(approximate(r)?) } else { None };
        let scale = if flag(r)? { Some((float(r)?, float(r)?)) } else { None };
        let read = NearestRead {
            table,
            index,
            position: position_of,
            method,
            columns,
            located,
            width,
            measure,
            descending,
            condition,
            first,
            detail,
            cost,
            rows,
            cut: None,
            approximate,
            scale,
        };
        Ok(Plan::Nearest(Box::new(read)))
    }
}

/// What an approximate read asks, as `Writer::approximate` wrote it.
fn approximate(r: &mut Reader<'_>) -> Result<ApproximateRead> {
    let metric = r.str()?;
    let accuracy = if flag(r)? { Some(r.u8()?) } else { None };
    let mut asked = [None; 3];
    for slot in &mut asked {
        *slot = if flag(r)? { Some(r.u32()?) } else { None };
    }
    let [search_list, beam_width, probes] = asked;
    let strategy = match r.u8()? {
        0 => Strategy::Pre,
        1 => Strategy::In,
        2 => Strategy::Post,
        tag => return Err(r.corrupt(&format!("no approximate read has strategy {tag}"))),
    };
    let (selectivity, fallback) = (float(r)?, flag(r)?);
    let target = SearchTarget { accuracy, search_list, beam_width, probes };
    Ok(ApproximateRead { metric, target, strategy, selectivity, fallback })
}
