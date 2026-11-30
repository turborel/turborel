//! [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §20.2, §20.3] The spatial
//! reference systems defined and the geometry columns registered, in
//! bytes, and a change to them, as the log records it.
//!
//! ```text
//! option:  0 none | 1 and the value
//! system:  name (str), id (i32 as u32), organization (option of str and
//!          i32 as u32), definition (str), description (option of str)
//! column:  table name, column (str), system's name (option of str)
//! lrm:     name (str), id (i32 as u32), organization (option of str and
//!          i32 as u32), definition (str), description (option of str),
//!          the ST_LRM value's stored form (bytes)
//! lr col:  table name, column (str), method's id (option of i32 as u32)
//! catalog: systems (count u32, each a system), columns (count u32, each a
//!          column), methods (count u32, each an lrm), linear referencing
//!          columns (count u32, each an lr col)
//! change:  0 define, a system | 1 drop, name (str) | 2 register, a
//!          column | 3 unregister, table name, column (str) | 4 define,
//!          an lrm | 5 drop, name (str) | 6 register, an lr col | 7
//!          unregister, table name, column (str)
//! ```

use super::{count, flag, put_flag, put_name, qualified};
use super::{optional, put_optional};
use crate::bytes::{Put, Reader};
use crate::catalog::{GeometryColumnDesc, LrColumnDesc, LrmDesc, SpatialCatalog, SpatialChange, SpatialRefSysDesc};
use crate::error::Result;

fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.put_u32(u32::from_le_bytes(v.to_le_bytes()));
}

fn get_i32(r: &mut Reader<'_>) -> Result<i32> {
    Ok(i32::from_le_bytes(r.u32()?.to_le_bytes()))
}

fn put_system(out: &mut Vec<u8>, s: &SpatialRefSysDesc) {
    out.put_str(&s.name);
    put_i32(out, s.id);
    put_organization(out, s.organization.as_ref());
    out.put_str(&s.definition);
    put_optional(out, s.description.as_deref());
}

fn system(r: &mut Reader<'_>) -> Result<SpatialRefSysDesc> {
    let (name, id, organization) = (r.str()?, get_i32(r)?, organization(r)?);
    Ok(SpatialRefSysDesc { name, id, organization, definition: r.str()?, description: optional(r)? })
}

fn put_column(out: &mut Vec<u8>, c: &GeometryColumnDesc) {
    put_name(out, &c.table);
    out.put_str(&c.column);
    put_optional(out, c.srs.as_deref());
}

fn column(r: &mut Reader<'_>) -> Result<GeometryColumnDesc> {
    Ok(GeometryColumnDesc { table: qualified(r)?, column: r.str()?, srs: optional(r)? })
}

fn put_organization(out: &mut Vec<u8>, organization: Option<&(String, i32)>) {
    put_flag(out, organization.is_some());
    if let Some((org, id)) = organization {
        out.put_str(org);
        put_i32(out, *id);
    }
}

fn organization(r: &mut Reader<'_>) -> Result<Option<(String, i32)>> {
    if flag(r)? { Ok(Some((r.str()?, get_i32(r)?))) } else { Ok(None) }
}

fn put_lrm(out: &mut Vec<u8>, l: &LrmDesc) {
    out.put_str(&l.name);
    put_i32(out, l.id);
    put_organization(out, l.organization.as_ref());
    out.put_str(&l.definition);
    put_optional(out, l.description.as_deref());
    out.put_bytes(&l.lrm);
}

fn lrm(r: &mut Reader<'_>) -> Result<LrmDesc> {
    let (name, id, organization) = (r.str()?, get_i32(r)?, organization(r)?);
    let (definition, description) = (r.str()?, optional(r)?);
    Ok(LrmDesc { name, id, organization, definition, description, lrm: r.bytes()?.to_vec() })
}

fn put_lr_column(out: &mut Vec<u8>, c: &LrColumnDesc) {
    put_name(out, &c.table);
    out.put_str(&c.column);
    put_flag(out, c.lrm.is_some());
    if let Some(id) = c.lrm {
        put_i32(out, id);
    }
}

fn lr_column(r: &mut Reader<'_>) -> Result<LrColumnDesc> {
    let (table, column) = (qualified(r)?, r.str()?);
    let lrm = if flag(r)? { Some(get_i32(r)?) } else { None };
    Ok(LrColumnDesc { table, column, lrm })
}

/// `spatial` in bytes.
pub(crate) fn put_spatial(out: &mut Vec<u8>, spatial: &SpatialCatalog) {
    out.put_u32(count(spatial.systems().len()));
    spatial.systems().iter().for_each(|s| put_system(out, s));
    out.put_u32(count(spatial.columns().len()));
    spatial.columns().iter().for_each(|c| put_column(out, c));
    out.put_u32(count(spatial.lrms().len()));
    spatial.lrms().iter().for_each(|l| put_lrm(out, l));
    out.put_u32(count(spatial.lr_columns().len()));
    spatial.lr_columns().iter().for_each(|c| put_lr_column(out, c));
}

/// The systems, columns, methods and linear referencing columns
/// `put_spatial` wrote.
pub(crate) fn spatial(r: &mut Reader<'_>) -> Result<SpatialCatalog> {
    let systems = (0..r.u32()?).map(|_| system(r)).collect::<Result<Vec<_>>>()?;
    let columns = (0..r.u32()?).map(|_| column(r)).collect::<Result<Vec<_>>>()?;
    let lrms = (0..r.u32()?).map(|_| lrm(r)).collect::<Result<Vec<_>>>()?;
    let lr_columns = (0..r.u32()?).map(|_| lr_column(r)).collect::<Result<Vec<_>>>()?;
    Ok(SpatialCatalog::of(systems, columns).with_lr(lrms, lr_columns))
}

/// `change` in bytes.
pub(crate) fn put_spatial_change(out: &mut Vec<u8>, change: &SpatialChange) {
    match change {
        SpatialChange::Define(s) => {
            out.put_u8(0);
            put_system(out, s);
        }
        SpatialChange::Drop(name) => {
            out.put_u8(1);
            out.put_str(name);
        }
        SpatialChange::Register(c) => {
            out.put_u8(2);
            put_column(out, c);
        }
        SpatialChange::Unregister(table, column) => {
            out.put_u8(3);
            put_name(out, table);
            out.put_str(column);
        }
        SpatialChange::DefineLrm(l) => {
            out.put_u8(4);
            put_lrm(out, l);
        }
        SpatialChange::DropLrm(name) => {
            out.put_u8(5);
            out.put_str(name);
        }
        SpatialChange::RegisterLr(c) => {
            out.put_u8(6);
            put_lr_column(out, c);
        }
        SpatialChange::UnregisterLr(table, column) => {
            out.put_u8(7);
            put_name(out, table);
            out.put_str(column);
        }
    }
}

/// The change `put_spatial_change` wrote.
pub(crate) fn spatial_change(r: &mut Reader<'_>) -> Result<SpatialChange> {
    match r.u8()? {
        0 => system(r).map(SpatialChange::Define),
        1 => r.str().map(SpatialChange::Drop),
        2 => column(r).map(SpatialChange::Register),
        3 => Ok(SpatialChange::Unregister(qualified(r)?, r.str()?)),
        4 => lrm(r).map(SpatialChange::DefineLrm),
        5 => r.str().map(SpatialChange::DropLrm),
        6 => lr_column(r).map(SpatialChange::RegisterLr),
        7 => Ok(SpatialChange::UnregisterLr(qualified(r)?, r.str()?)),
        tag => Err(r.corrupt(&format!("{tag} is not the tag of a spatial change"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::QualifiedName;

    /// Verifies: [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §20.2, §20.3,
    /// §21.2.2, §21.2.3] systems, columns, linear referencing methods and
    /// columns, and each change read back as written.
    #[test]
    fn spatial_catalog_reads_back_as_written() {
        let system = SpatialRefSysDesc {
            name: "LOCAL".into(),
            id: -7,
            organization: Some(("ACME".into(), 12_i32)),
            definition: "LOCAL_CS[\"x\"]".into(),
            description: None,
        };
        let column = GeometryColumnDesc { table: QualifiedName { auth: "A".into(), ident: "T".into() }, column: "G".into(), srs: None };
        let lrm = LrmDesc {
            name: "KM".into(),
            id: 3,
            organization: Some(("ACME".into(), 4_i32)),
            definition: "LRM(...)".into(),
            description: Some("posts".into()),
            lrm: vec![1, 0, 2],
        };
        let lr_column = LrColumnDesc { table: column.table.clone(), column: "L".into(), lrm: Some(3_i32) };
        let catalog = SpatialCatalog::of(vec![system.clone()], vec![column.clone()]).with_lr(vec![lrm.clone()], vec![lr_column.clone()]);
        let mut out = Vec::new();
        put_spatial(&mut out, &catalog);
        let mut r = Reader::new(&out, "spatial");
        assert_eq!(spatial(&mut r).unwrap(), catalog);
        r.finish().unwrap();
        let changes = [
            SpatialChange::Define(system),
            SpatialChange::Drop("LOCAL".into()),
            SpatialChange::Register(column.clone()),
            SpatialChange::Unregister(column.table, column.column),
            SpatialChange::DefineLrm(lrm),
            SpatialChange::DropLrm("KM".into()),
            SpatialChange::RegisterLr(lr_column.clone()),
            SpatialChange::UnregisterLr(lr_column.table, lr_column.column),
        ];
        for change in changes {
            let mut written = Vec::new();
            put_spatial_change(&mut written, &change);
            let mut read = Reader::new(&written, "change");
            assert_eq!(spatial_change(&mut read).unwrap(), change);
            read.finish().unwrap();
        }
    }

    /// Verifies: [DESIGN] RULES.md D25: a spatial change of no known tag is
    /// SQLCODE -916, reported as a malformed record at its byte.
    /// Regression test (R-TEST-7): its message lacked where and what was
    /// malformed, as the reader's other refusals give it.
    #[test]
    fn an_unknown_spatial_change_is_corrupt() {
        let err = spatial_change(&mut Reader::new(&[9], "change")).unwrap_err();
        assert_eq!(err.code, crate::error::Code::Corrupt);
        assert_eq!(err.msg, "a stored change is malformed at byte 1: 9 is not the tag of a spatial change");
    }
}
