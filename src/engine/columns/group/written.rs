//! \[DESIGN\] A frozen row group written (RULES.md D31, D1148, D3854), of
//! rows, of a load's columns given as records, or of records given a
//! column at a time. Each column's chunks are made of its values written,
//! and its zones, Bloom filters, imprints and sketch of them read where
//! they are (`column.rs`). So each makes the same group.

use std::borrow::Cow;

use super::column::{Column, Decoded, Rowed};
use super::ids::{Keyed, write_by_id, write_ids};
use super::zones::write_column;
use super::{Group, Pages, Seal, Zone, count32, header, pax, put_chain};
use crate::disk::pager::PageId;
use crate::engine::columns::sketch::Edges;
use crate::engine::columns::{Fields, imprints, sketch};
use crate::error::{Code, Result, SqlError};
use crate::storage::RowId;
use crate::storage::lanes::Records;
use crate::value::{DataType, Value};

/// \[DESIGN\] (RULES.md D1342, D3855) Hangs on each chunk of `columns`
/// the table of symbols the texts of its block were coded by, of
/// `fields`. One table is shared by the chunks of a block, for the group's
/// header to hold once. It is asked of the fields after their chunks are
/// written, so a block none of whose chunks ended coded by its table
/// holds none.
fn tabled(fields: &[Fields<'_>], columns: &mut [Vec<Zone>]) {
    for (zones, fields) in columns.iter_mut().zip(fields) {
        for zone in zones {
            zone.table = fields.coded_at(usize::try_from(zone.run.first).unwrap_or(usize::MAX));
        }
    }
}

impl Group {
    /// Writes `rows`, whose ids are `ids`, a column of each of `types`, as
    /// a group, in their order. Its rows are in the order of the columns at
    /// `order`. Those at `bloom` get Bloom filters, and those at `named`
    /// sketches, if they take them.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the rows are not of the types or not one for each id,
    /// -900 if there are too many, or an error of the pages. Nothing written
    /// is then kept.
    pub fn write<S: Seal, R: AsRef<[Value]>>(
        pages: &Pages<'_, S>,
        types: &[DataType],
        (ids, rows): (&[RowId], &[R]),
        (order, bloom, named): (&[usize], &[usize], &[usize]),
    ) -> Result<Group> {
        if ids.len() != rows.len() {
            return Err(SqlError::new(Code::Api, "[DESIGN] a group's rows are not one for each of its ids"));
        }
        let fields = (0..types.len())
            .zip(types)
            .map(|(at, t)| Fields::of(t, rows.iter().map(|r| r.as_ref().get(at).unwrap_or(&Value::Null))))
            .collect::<Result<Vec<_>>>()?;
        let columns: Vec<Rowed<'_, R>> = (0..types.len()).map(|at| Rowed { rows, at }).collect();
        Self::write_from(pages, types, (ids, &fields, &columns), (order, bloom, named))
    }

    /// \[DESIGN\] (RULES.md D1148) As `write`, of rows given by column. For
    /// each of `types`, in order, its values are given as their type writes
    /// them in a record, and each column's chunks are made of its records
    /// as they are. The group is the one `write` makes of the same rows,
    /// byte for byte.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if there are too many, -910 if there is not a column of
    /// each type with a value of each id, or an error of the pages. Nothing
    /// written is then kept.
    pub fn write_records<S: Seal>(
        pages: &Pages<'_, S>,
        types: &[DataType],
        (ids, records): (&[RowId], &[Records]),
        (order, bloom, named): (&[usize], &[usize], &[usize]),
    ) -> Result<Group> {
        if records.len() != types.len() || records.iter().any(|r| r.len() != ids.len()) {
            return Err(SqlError::new(Code::Api, "[DESIGN] a group's columns are not one of each type, a value of each row"));
        }
        let fields: Vec<Fields<'_>> = types.iter().zip(records).map(|(t, r)| Fields::from_records(t, Cow::Borrowed(r))).collect();
        let columns: Vec<Decoded<'_>> = types.iter().zip(records).map(|(t, r)| Decoded::new(t, r)).collect();
        Self::write_from(pages, types, (ids, &fields, &columns), (order, bloom, named))
    }

    /// As `write`, of the values of each column written, `fields`, and
    /// read, `columns`.
    fn write_from<S: Seal, C: Column>(
        pages: &Pages<'_, S>,
        types: &[DataType],
        (ids, fields, columns): (&[RowId], &[Fields<'_>], &[C]),
        (order, bloom, named): (&[usize], &[usize], &[usize]),
    ) -> Result<Group> {
        let mut written = Vec::new();
        let made = Self::write_all(pages, types, (ids, fields, columns), (order, bloom, named), &mut written);
        if made.is_err() {
            pages.free(&written);
        }
        made
    }

    fn write_all<S: Seal, C: Column>(
        pages: &Pages<'_, S>,
        types: &[DataType],
        (ids, fields, values): (&[RowId], &[Fields<'_>], &[C]),
        (order, bloom, named): (&[usize], &[usize], &[usize]),
        written: &mut Vec<PageId>,
    ) -> Result<Group> {
        let (id_runs, by_id) = (write_ids(pages, ids, written)?, write_by_id(pages, ids, written)?);
        let parts = if pages.pax {
            let mut columns = pax::write_pax(pages, types, (fields, values, bloom), written)?;
            tabled(fields, &mut columns);
            let edges = imprints::put_all(pages, (types, values), &mut columns, written)?;
            let sketches = sketch::put_all(pages, (types, values, named), &mut columns, written)?;
            Parts { columns, edges, sketches, lanes: vec![None; types.len()] }
        } else {
            let mut parts = Parts::default();
            for (c, ((t, f), v)) in types.iter().zip(fields).zip(values).enumerate() {
                parts.push(column_written(pages, (c, t), (f, v), (bloom, named), written)?);
            }
            parts
        };
        Self::assembled(pages, types, (ids, id_runs, by_id), parts, (order, named, written))
    }

    /// \[DESIGN\] (RULES.md D3854) As `write_records`, of each column's
    /// records asked of `column` by its place, one at a time and in order.
    /// Each column's chunks, imprints, sketch and lengths lane are written
    /// and its records dropped before the next column is asked for, so a
    /// writer holds one column's records, not every row's. The group is
    /// the one `write_records` makes of the same records, byte for byte.
    /// The hybrid layout writes a page of every column at once, so there
    /// every column is asked for first.
    ///
    /// # Errors
    ///
    /// As `write_records`, and `column`'s. Nothing written is then kept.
    pub fn write_by_column<S: Seal>(
        pages: &Pages<'_, S>,
        types: &[DataType],
        ids: &[RowId],
        (order, bloom, named): (&[usize], &[usize], &[usize]),
        column: &mut dyn FnMut(usize) -> Result<Records>,
    ) -> Result<Group> {
        if pages.pax {
            let records = (0..types.len()).map(&mut *column).collect::<Result<Vec<_>>>()?;
            return Self::write_records(pages, types, (ids, &records), (order, bloom, named));
        }
        let mut written = Vec::new();
        let made = Self::write_each(pages, types, ids, (order, bloom, named), (column, &mut written));
        if made.is_err() {
            pages.free(&written);
        }
        made
    }

    /// As `write_by_column`, noting each page it writes in `written`.
    fn write_each<S: Seal>(
        pages: &Pages<'_, S>,
        types: &[DataType],
        ids: &[RowId],
        (order, bloom, named): (&[usize], &[usize], &[usize]),
        (column, written): (&mut dyn FnMut(usize) -> Result<Records>, &mut Vec<PageId>),
    ) -> Result<Group> {
        let (id_runs, by_id) = (write_ids(pages, ids, written)?, write_by_id(pages, ids, written)?);
        let mut parts = Parts::default();
        for (c, t) in types.iter().enumerate() {
            let records = column(c)?;
            if records.len() != ids.len() {
                return Err(SqlError::new(Code::Api, "[DESIGN] a group's columns are not one of each type, a value of each row"));
            }
            let f = Fields::from_records(t, Cow::Borrowed(&records));
            parts.push(column_written(pages, (c, t), (&f, &Decoded::new(t, &records)), (bloom, named), written)?);
        }
        Self::assembled(pages, types, (ids, id_runs, by_id), parts, (order, named, written))
    }

    /// The group of `ids`, their runs and keys as written, `id_runs` and
    /// `by_id`, and the `parts` of its columns, its header written last.
    fn assembled<S: Seal>(
        pages: &Pages<'_, S>,
        types: &[DataType],
        (ids, (id_runs, id_keys), (by_id, by_id_keys)): (&[RowId], Keyed, Keyed),
        Parts { columns, edges, sketches, lanes }: Parts,
        (order, named, written): (&[usize], &[usize], &mut Vec<PageId>),
    ) -> Result<Group> {
        let (Some(&first), Some(&last)) = (ids.iter().min(), ids.iter().max()) else {
            return Err(SqlError::new(Code::Api, "[DESIGN] a frozen row group of no rows"));
        };
        let keys = if by_id.is_empty() { id_keys } else { by_id_keys };
        let mut group = Group {
            first,
            last,
            rows: count32(ids.len())?,
            ids: id_runs,
            by_id,
            keys,
            columns: columns.into_iter().map(Some).collect(),
            order: order.to_vec(),
            pax: pages.pax,
            edges,
            sketched: named.to_vec(),
            sketches,
            lanes,
            header: Vec::new(),
            place: (pages.file, pages.base),
        };
        group.header = put_chain(pages, &header::encode(&group, types)?, written)?;
        Ok(group)
    }
}

/// What a group's columns are written as, of each its chunks, its
/// imprints' edges, its sketch's edges and its lengths lane.
#[derive(Default)]
struct Parts {
    columns: Vec<Vec<Zone>>,
    edges: Vec<Vec<Value>>,
    sketches: Vec<Edges>,
    lanes: Vec<Option<Vec<Zone>>>,
}

impl Parts {
    /// Adds the next column's.
    fn push(&mut self, (zones, edges, sketch, lane): Written) {
        self.columns.push(zones);
        self.edges.push(edges);
        self.sketches.push(sketch);
        self.lanes.push(lane);
    }
}

/// A column written, its chunks, imprints' edges, sketch's edges and lane.
type Written = (Vec<Zone>, Vec<Value>, Edges, Option<Vec<Zone>>);

/// \[DESIGN\] (RULES.md D3854) Writes column `c`, of type `t`, its values
/// written `f` and read `v`, outside the hybrid layout: its chunks, with a
/// Bloom filter if `bloom` names it, then its imprints, its sketch if
/// `named` names it and its lengths lane. Each column's pages follow the
/// one's before it, so a group is the same whether its columns are given
/// all at once or one at a time.
fn column_written<S: Seal, C: Column>(
    pages: &Pages<'_, S>,
    (c, t): (usize, &DataType),
    (f, v): (&Fields<'_>, &C),
    (bloom, named): (&[usize], &[usize]),
    written: &mut Vec<PageId>,
) -> Result<Written> {
    let mut zones = vec![write_column(pages, t, (f, v, bloom.contains(&c)), written)?];
    let (t, f, v) = (std::slice::from_ref(t), std::slice::from_ref(f), std::slice::from_ref(v));
    tabled(f, &mut zones);
    let edges = imprints::put_all(pages, (t, v), &mut zones, written)?.pop().unwrap_or_default();
    let sketched: &[usize] = if named.contains(&c) { &[0] } else { &[] };
    let sketch = sketch::put_all(pages, (t, v, sketched), &mut zones, written)?.pop().unwrap_or_default();
    let lane = super::lanes::write(pages, t, f, written)?.pop().flatten();
    Ok((zones.pop().unwrap_or_default(), edges, sketch, lane))
}
