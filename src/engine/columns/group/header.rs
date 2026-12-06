//! \[DESIGN\] A frozen row group's header, written and read back as
//! `group.rs` describes it.

use std::sync::Arc;

use super::super::fsst::Symbols;
use super::super::sketch::Edges;
use super::summary::{Overall, Placed, Summary};
use super::{Filter, FrameNote, GROUP_FORMAT, Group, LENGTH, Pages, Part, Run, Seal, Zone, corrupt, count32, read_chain};
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::value::{DataType, Value};

fn put_u32(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(&n.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, n: u64) {
    out.extend_from_slice(&n.to_le_bytes());
}

fn put_run(out: &mut Vec<u8>, run: &Run) {
    put_u32(out, run.first);
    put_u32(out, run.rows);
    put_u64(out, run.page.0);
    put_u32(out, run.at);
    put_u32(out, run.len);
}

fn put_bound(out: &mut Vec<u8>, v: &Value, t: &DataType) -> Result<()> {
    let bytes = t.encode_record(v)?;
    put_u32(out, count32(bytes.len())?);
    out.extend_from_slice(&bytes);
    Ok(())
}

/// Appends `bounds`, if any, of type `t`.
fn put_bounds(out: &mut Vec<u8>, bounds: Option<&(Value, Value)>, t: &DataType) -> Result<()> {
    match bounds {
        Some((least, greatest)) => {
            out.push(1);
            put_bound(out, least, t)?;
            put_bound(out, greatest, t)?;
        }
        None => out.push(0),
    }
    Ok(())
}

/// The header of `group`, its columns of `types`.
pub(super) fn encode(group: &Group, types: &[DataType]) -> Result<Vec<u8>> {
    let mut out = vec![GROUP_FORMAT];
    put_u64(&mut out, group.first);
    put_u64(&mut out, group.last);
    put_u32(&mut out, group.rows);
    put_places(&mut out, &group.order)?;
    out.push(layout_of(group));
    for runs in [&group.ids, &group.by_id] {
        put_u32(&mut out, count32(runs.len())?);
        for run in runs {
            put_run(&mut out, run);
        }
    }
    for &key in &group.keys {
        put_u64(&mut out, key);
    }
    put_u32(&mut out, count32(group.columns.len())?);
    for (c, t) in types.iter().enumerate().take(group.columns.len()) {
        put_zones(&mut out, group.zones(c)?.unwrap_or_default(), t)?;
    }
    for (edges, t) in group.edges.iter().zip(types) {
        put_u32(&mut out, count32(edges.len())?);
        for edge in edges {
            put_bound(&mut out, edge, t)?;
        }
    }
    put_places(&mut out, &group.sketched)?;
    for (edges, t) in group.sketches.iter().zip(types) {
        put_u32(&mut out, count32(edges.each().count())?);
        for (text, point) in edges.each() {
            out.push(u8::from(point));
            put_bound(&mut out, &Value::Char(text.into()), t)?;
        }
    }
    put_lanes(&mut out, group)?;
    put_tables(&mut out, group)?;
    Ok(out)
}

/// Appends the chunks `zones` of a column of type `t`.
fn put_zones(out: &mut Vec<u8>, zones: &[Zone], t: &DataType) -> Result<()> {
    put_u32(out, count32(zones.len())?);
    for zone in zones {
        put_run(out, &zone.run);
        put_u32(out, zone.nulls);
        put_bounds(out, zone.bounds.as_ref(), t)?;
        put_u32(out, count32(zone.parts.len())?);
        for part in &zone.parts {
            put_u32(out, part.nulls);
            put_bounds(out, part.bounds.as_ref(), t)?;
            put_filter(out, part.filter);
            put_filter(out, part.imprint);
            put_filter(out, part.sketch);
        }
    }
    Ok(())
}

/// The bit of a header's layout byte set of a group written in the hybrid
/// layout. A header's layout byte is read by its bits, each saying one
/// thing of the group, so a section a later layout adds at the header's
/// end has a bit of its own, and sections follow in the order of their
/// bits. A group written by columns with none of the sections has a
/// layout byte of 0.
pub(super) const HYBRID: u8 = 1;
/// \[DESIGN\] (RULES.md D1319) The bit of a header's layout byte set of a
/// group written by columns that has lengths lanes, which then follow its
/// sketches. A group in the hybrid layout has none.
pub(super) const LANED: u8 = 2;
/// \[DESIGN\] (RULES.md D1342) The bit of a header's layout byte set if
/// tables of symbols end the header, after its lanes if it has any. A
/// header that holds none has neither the bit nor the section. One cut
/// before them is refused, because its layout says they follow.
pub(super) const TABLED: u8 = 4;

/// Whether `group` has a lengths lane of any column.
fn laned(group: &Group) -> bool {
    (0..group.lanes.len()).any(|c| group.lane(c).is_some())
}

/// \[DESIGN\] (RULES.md D3857) The tables of symbols `group` holds, each
/// with its column's place, the first of the column's chunks it is
/// shared by and how many, in order. A table is shared by chunks one
/// after another, those of a block of the column's texts.
fn tables_of(group: &Group) -> Vec<(usize, (usize, usize), &Arc<Symbols>)> {
    let mut out = Vec::new();
    for (c, zones) in group.columns.iter().enumerate() {
        let Some(zones) = zones else { continue };
        let mut at = 0;
        while let Some(zone) = zones.get(at) {
            let shared = zones.iter().skip(at).take_while(|z| same_table(z.table.as_ref(), zone.table.as_ref())).count().max(1);
            if let Some(table) = &zone.table {
                out.push((c, (at, shared), table));
            }
            at = at.saturating_add(shared);
        }
    }
    out
}

/// Whether two chunks are read by one table, or neither by any.
fn same_table(a: Option<&Arc<Symbols>>, b: Option<&Arc<Symbols>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// The layout byte of `group`'s header, an or of its bits.
fn layout_of(group: &Group) -> u8 {
    let shape = match (group.pax, laned(group)) {
        (true, _) => HYBRID,
        (false, true) => LANED,
        (false, false) => 0,
    };
    if tables_of(group).is_empty() { shape } else { shape | TABLED }
}

/// \[DESIGN\] (RULES.md D1319) Appends the lengths lanes of `group`, if
/// it has any. That is how many, then for each its column's place and its
/// chunks, as a column of `LENGTH` writes them. Its layout byte says they
/// follow (its bit `LANED`), so a header cut before them is refused. A
/// group with no lane has neither the bit nor the section.
fn put_lanes(out: &mut Vec<u8>, group: &Group) -> Result<()> {
    if layout_of(group) & LANED == 0 {
        return Ok(());
    }
    let lanes: Vec<(usize, &[Zone])> = (0..group.lanes.len()).filter_map(|c| group.lane(c).map(|zones| (c, zones))).collect();
    put_u32(out, count32(lanes.len())?);
    for (column, zones) in lanes {
        put_u32(out, count32(column)?);
        put_zones(out, zones, &LENGTH)?;
    }
    Ok(())
}

/// \[DESIGN\] (RULES.md D1342, D3857) Appends the tables of symbols of
/// `group`, if it holds any. That is how many, then for each its column's
/// place, the first chunk of the column it reads and how many, the bytes
/// it takes, and the table as `fsst.rs` writes it. The bytes come before
/// the table, so a reader that does not want the column passes over it
/// and reads none of it.
fn put_tables(out: &mut Vec<u8>, group: &Group) -> Result<()> {
    let tables = tables_of(group);
    if tables.is_empty() {
        return Ok(());
    }
    put_u32(out, count32(tables.len())?);
    for (column, (first, shared), table) in tables {
        put_u32(out, count32(column)?);
        put_u32(out, count32(first)?);
        put_u32(out, count32(shared)?);
        let mut written = Vec::with_capacity(table.written());
        table.write(&mut written);
        put_u32(out, count32(written.len())?);
        out.extend_from_slice(&written);
    }
    Ok(())
}

/// Appends the places of columns `places`.
fn put_places(out: &mut Vec<u8>, places: &[usize]) -> Result<()> {
    put_u32(out, count32(places.len())?);
    for &place in places {
        put_u32(out, u32::try_from(place).map_err(|_| corrupt("a column's place is too large"))?);
    }
    Ok(())
}

/// Appends where a part's filter, imprints or sketch codes are, if they are.
fn put_filter(out: &mut Vec<u8>, filter: Option<Filter>) {
    match filter {
        Some(f) => {
            out.push(1);
            put_u64(out, f.page.0);
            put_u32(out, f.at);
            put_u32(out, f.len);
        }
        None => out.push(0),
    }
}

/// Why a header ends before its fields do. Its layout changes in place
/// while the format stays 1, with no migration. So a group written by a
/// build of an older layout reads as short, as a damaged one does.
const SHORT: &str = "its header ends before its fields do, as one written by a build of an older layout of this format would \
                     (reload the table), or a damaged one";

/// Bytes of a chunk's run and count of nulls, as `put_run` and `put_u32`
/// write them.
const ZONE_FIXED: usize = 28;
/// Bytes of a part's count of nulls.
const NULLS_BYTES: usize = 4;
/// Bytes of where a filter is, as `put_filter` writes it after its flag.
const FILTER_BYTES: usize = 16;

/// A header's bytes, read in order.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(n).ok_or_else(|| corrupt(SHORT))?;
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8> {
        self.take(1)?.first().copied().ok_or_else(|| corrupt(SHORT))
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes(<[u8; 4]>::try_from(b).map_err(|_| corrupt(SHORT))?))
    }

    fn u64(&mut self) -> Result<u64> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes(<[u8; 8]>::try_from(b).map_err(|_| corrupt(SHORT))?))
    }

    fn count(&mut self) -> Result<usize> {
        usize::try_from(self.u32()?).map_err(|_| corrupt("a count is too large"))
    }

    fn run(&mut self) -> Result<Run> {
        Ok(Run { first: self.u32()?, rows: self.u32()?, page: PageId(self.u64()?), at: self.u32()?, len: self.u32()? })
    }

    /// The least ids of `runs` runs a row is found by. They must ascend,
    /// since a row's run is found by halving them.
    fn keys(&mut self, runs: usize) -> Result<Vec<u64>> {
        let keys = (0..runs).map(|_| self.u64()).collect::<Result<Vec<_>>>()?;
        if !super::ids::increasing(&keys) {
            return Err(corrupt("its runs' least ids do not ascend"));
        }
        Ok(keys)
    }

    /// A group's layout as its summary holds it, whether it is the hybrid.
    fn layout(&mut self) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            HYBRID => Ok(true),
            _ => Err(corrupt("its layout is of another format")),
        }
    }

    /// A group's layout as its header holds it, by its bits. They say
    /// whether it is the hybrid, whether lengths lanes follow its sketches
    /// (RULES.md D1319), and whether tables of symbols end the header
    /// (RULES.md D1342). A bit this reader knows no section of is refused,
    /// never passed over, because the bytes of its section would be read
    /// as another's. A hybrid group said to have lanes is refused too,
    /// because none is written so.
    fn header_layout(&mut self) -> Result<(bool, bool, bool)> {
        let byte = self.byte()?;
        if byte & !(HYBRID | LANED | TABLED) != 0 || byte & (HYBRID | LANED) == HYBRID | LANED {
            return Err(corrupt("its layout is of another format"));
        }
        Ok((byte & HYBRID != 0, byte & LANED != 0, byte & TABLED != 0))
    }

    /// \[DESIGN\] (RULES.md D1342, D3857) The tables of symbols a header
    /// ends with if its layout says they `follow`. Each is hung on the
    /// chunks of its column among `columns` it says it reads, shared by
    /// them. The table of a column the header was read without (RULES.md
    /// D1173) is passed over by the bytes it takes, none of it read. So a
    /// reader of other columns reads sixteen bytes a table and holds
    /// nothing of it.
    fn tables(&mut self, columns: &mut [Option<Vec<Zone>>], follow: bool) -> Result<()> {
        if !follow {
            return Ok(());
        }
        for _ in 0..self.count()? {
            let (column, first, shared, len) = (self.count()?, self.count()?, self.count()?, self.count()?);
            let written = self.take(len)?;
            let Some(zones) = columns.get_mut(column).ok_or_else(|| corrupt("a table of symbols is of no column"))? else { continue };
            let (symbols, taken) = Symbols::read(written).ok_or_else(|| corrupt("a table of symbols is malformed"))?;
            if taken != len {
                return Err(corrupt("a table of symbols is not the bytes it says"));
            }
            let table = Arc::new(symbols);
            let read = zones.get_mut(first..first.saturating_add(shared)).filter(|z| !z.is_empty());
            for zone in read.ok_or_else(|| corrupt("a table of symbols is of chunks its column does not have"))? {
                zone.table = Some(Arc::clone(&table));
            }
        }
        Ok(())
    }

    fn bound(&mut self, t: &DataType) -> Result<Value> {
        let len = self.count()?;
        t.decode_record(self.take(len)?).ok_or_else(|| corrupt("a bound is not of its column's type"))
    }

    fn bounds(&mut self, t: &DataType) -> Result<Option<(Value, Value)>> {
        match self.byte()? {
            0 => Ok(None),
            1 => Ok(Some((self.bound(t)?, self.bound(t)?))),
            _ => Err(corrupt("a chunk's bounds are of another format")),
        }
    }

    fn filter(&mut self) -> Result<Option<Filter>> {
        match self.byte()? {
            0 => Ok(None),
            1 => Ok(Some(Filter { page: PageId(self.u64()?), at: self.u32()?, len: self.u32()? })),
            _ => Err(corrupt("a part's filter is of another format")),
        }
    }

    fn part(&mut self, t: &DataType) -> Result<Part> {
        Ok(Part { nulls: self.u32()?, bounds: self.bounds(t)?, filter: self.filter()?, imprint: self.filter()?, sketch: self.filter()? })
    }

    fn places(&mut self) -> Result<Vec<usize>> {
        (0..self.count()?).map(|_| self.count()).collect()
    }

    /// A column's sketch's edges, of type `t`, if they are `read`, else
    /// passed over and none held (RULES.md D3855).
    fn sketch(&mut self, t: &DataType, read: bool) -> Result<Edges> {
        let (mut texts, mut points) = (Vec::new(), Vec::new());
        let count = self.count()?;
        if !read {
            for _ in 0..count {
                self.byte()?;
                self.skip_bound()?;
            }
            return Ok(Edges::default());
        }
        for _ in 0..count {
            points.push(match self.byte()? {
                0 => false,
                1 => true,
                _ => return Err(corrupt("a sketch's edge is of another format")),
            });
            let Value::Char(text) = self.bound(t)? else { return Err(corrupt("a sketch's edge is not a string")) };
            texts.push(text.into());
        }
        if texts.is_empty() {
            return Ok(Edges::default());
        }
        Edges::new(texts, points).ok_or_else(|| corrupt("a sketch's edges are not in order"))
    }

    fn zone(&mut self, t: &DataType) -> Result<Zone> {
        let run = self.run()?;
        let nulls = self.u32()?;
        let bounds = self.bounds(t)?;
        let parts = (0..self.count()?).map(|_| self.part(t)).collect::<Result<Vec<_>>>()?;
        Ok(Zone { run, nulls, bounds, parts, table: None, found: FrameNote::default() })
    }

    /// \[DESIGN\] (RULES.md D3855) A column's imprint edges, of type `t`,
    /// if they are `read`, else passed over by their bytes and none held.
    fn edges(&mut self, t: &DataType, read: bool) -> Result<Vec<Value>> {
        let count = self.count()?;
        if read {
            return (0..count).map(|_| self.bound(t)).collect();
        }
        for _ in 0..count {
            self.skip_bound()?;
        }
        Ok(Vec::new())
    }

    /// Passes over a bound, its value not decoded.
    fn skip_bound(&mut self) -> Result<()> {
        let len = self.count()?;
        self.take(len).map(|_| ())
    }

    /// Passes over bounds, as `bounds` reads them.
    fn skip_bounds(&mut self) -> Result<()> {
        match self.byte()? {
            0 => Ok(()),
            1 => self.skip_bound().and_then(|()| self.skip_bound()),
            _ => Err(corrupt("a chunk's bounds are of another format")),
        }
    }

    /// Passes over a part's filter, as `filter` reads it.
    fn skip_filter(&mut self) -> Result<()> {
        match self.byte()? {
            0 => Ok(()),
            1 => self.take(FILTER_BYTES).map(|_| ()),
            _ => Err(corrupt("a part's filter is of another format")),
        }
    }

    /// \[DESIGN\] (RULES.md D1319) The lengths lanes a header ends with if
    /// its layout says they `follow`, by their columns' places among
    /// `width`. Those of the columns `wanted` are read and the others
    /// passed over. None of a header whose layout names none.
    fn lanes(&mut self, width: usize, wanted: Option<&[usize]>, follow: bool) -> Result<Vec<Option<Vec<Zone>>>> {
        let mut lanes = vec![None; width];
        if !follow {
            return Ok(lanes);
        }
        for _ in 0..self.count()? {
            let column = self.count()?;
            let slot = lanes.get_mut(column).ok_or_else(|| corrupt("a lengths lane is of no column"))?;
            if wanted.is_none_or(|w| w.contains(&column)) {
                *slot = Some((0..self.count()?).map(|_| self.zone(&LENGTH)).collect::<Result<Vec<_>>>()?);
            } else {
                self.skip_zones()?;
            }
        }
        Ok(lanes)
    }

    /// Passes over a column's chunks, as `zone` reads each, none of its
    /// values decoded (RULES.md D1173).
    fn skip_zones(&mut self) -> Result<()> {
        for _ in 0..self.count()? {
            self.take(ZONE_FIXED)?;
            self.skip_bounds()?;
            for _ in 0..self.count()? {
                self.take(NULLS_BYTES)?;
                self.skip_bounds()?;
                (0_u8..3).try_for_each(|_| self.skip_filter())?;
            }
        }
        Ok(())
    }
}

/// The group whose header's chain begins at page `first`, its columns of
/// `types`. The chunks are read of the columns `wanted`, or of every column
/// if none is given (RULES.md D1173). Each other column's are passed over,
/// none of their bounds decoded.
///
/// # Errors
///
/// As `Pages::get`, and SQLCODE -916 if its header is malformed, of
/// another format, or of other columns.
pub fn read<S: Seal>(pages: &Pages<'_, S>, first: PageId, types: &[DataType], wanted: Option<&[usize]>) -> Result<Group> {
    let (bytes, header) = read_chain(pages, first)?;
    let mut r = Reader(&bytes);
    let format = r.byte()?;
    if format != GROUP_FORMAT {
        return Err(corrupt("its header is of another format"));
    }
    let (first_id, last, rows) = (r.u64()?, r.u64()?, r.u32()?);
    let order = r.places()?;
    let (pax, with_lanes, with_tables) = r.header_layout()?;
    let ids = (0..r.count()?).map(|_| r.run()).collect::<Result<Vec<_>>>()?;
    let by_id = (0..r.count()?).map(|_| r.run()).collect::<Result<Vec<_>>>()?;
    let keys = r.keys(if by_id.is_empty() { ids.len() } else { by_id.len() })?;
    if r.count()? != types.len() {
        return Err(corrupt("its columns are not its table's"));
    }
    let wants = |c: usize| wanted.is_none_or(|w| w.contains(&c));
    let mut columns = Vec::with_capacity(types.len());
    for (c, t) in types.iter().enumerate() {
        if wants(c) {
            columns.push(Some((0..r.count()?).map(|_| r.zone(t)).collect::<Result<Vec<_>>>()?));
        } else {
            r.skip_zones()?;
            columns.push(None);
        }
    }
    // [DESIGN] RULES.md D3855. A column's imprint edges and sketch are read with its chunks, and passed over with them.
    let edges = types.iter().enumerate().map(|(c, t)| r.edges(t, wants(c))).collect::<Result<Vec<_>>>()?;
    let named = r.places()?;
    let sketches = types.iter().enumerate().map(|(c, t)| r.sketch(t, wants(c))).collect::<Result<Vec<_>>>()?;
    let lanes = r.lanes(types.len(), wanted, with_lanes)?;
    r.tables(&mut columns, with_tables)?;
    if !r.0.is_empty() {
        return Err(corrupt("its header has bytes past its end"));
    }
    let place = (pages.file, pages.base);
    Ok(Group { first: first_id, last, rows, ids, by_id, keys, columns, order, pax, edges, sketched: named, sketches, lanes, header, place })
}

/// Appends `summary`, its columns of `types`, as a table's directory holds
/// it.
///
/// ```text
/// summary:  header page u64 | segment u64 (0 for none) | base u64 |
///           length u64 | first id u64 | last id u64 | rows u32 |
///           order u32 | each: column u32 | blooms u32 | each: column u32 |
///           sketched u32 | each: column u32 | layout u8 (1 of the hybrid) |
///           columns u32 | each: nulls u32 | bounds u8 | least | greatest
/// ```
///
/// # Errors
///
/// SQLCODE -910 if a bound is not of its column's type, or -900 if it is
/// too large.
pub fn put_summary(out: &mut Vec<u8>, summary: &Summary, types: &[DataType]) -> Result<()> {
    put_u64(out, summary.header.0);
    // [DESIGN] RULES.md D1146. Its segment, 0 for none, its base and length.
    let placed = summary.extent.map_or([0; 3], |p| [p.segment, p.base, p.length]);
    for n in placed {
        put_u64(out, n);
    }
    put_u64(out, summary.first);
    put_u64(out, summary.last);
    put_u32(out, summary.rows);
    for places in [&summary.order, &summary.blooms, &summary.sketched] {
        put_places(out, places)?;
    }
    out.push(u8::from(summary.pax));
    put_u32(out, count32(summary.columns.len())?);
    for (overall, t) in summary.columns.iter().zip(types) {
        put_u32(out, overall.nulls);
        put_bounds(out, overall.bounds.as_ref(), t)?;
    }
    Ok(())
}

/// The summaries `bytes` hold one after another, their columns of `types`.
///
/// # Errors
///
/// SQLCODE -916 if one is malformed, or of other columns.
pub fn read_summaries(bytes: &[u8], types: &[DataType]) -> Result<Vec<Summary>> {
    let mut r = Reader(bytes);
    let mut out = Vec::new();
    while !r.0.is_empty() {
        let header = PageId(r.u64()?);
        let (segment, base, length) = (r.u64()?, r.u64()?, r.u64()?);
        let extent = (segment != 0).then_some(Placed { segment, base, length });
        let (first, last, rows) = (r.u64()?, r.u64()?, r.u32()?);
        let (order, blooms, sketched) = (r.places()?, r.places()?, r.places()?);
        let pax = r.layout()?;
        if r.count()? != types.len() {
            return Err(corrupt("its summary's columns are not its table's"));
        }
        let columns = types.iter().map(|t| Ok(Overall { nulls: r.u32()?, bounds: r.bounds(t)? })).collect::<Result<Vec<_>>>()?;
        out.push(Summary { header, first, last, rows, order, blooms, sketched, pax, columns, extent });
    }
    Ok(out)
}
