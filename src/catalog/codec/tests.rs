//! The unit tests check that what is not a description is refused (RULES.md
//! R-TEST-2).

use super::*;
use crate::catalog::{ColumnDesc, Generated, Generation, Identity, SequenceDesc};
use crate::error::Code;
use crate::value::{DataType, Spelled};

/// Bytes of `fill`, then `tail`.
fn bytes(fill: impl FnOnce(&mut Vec<u8>), tail: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    fill(&mut out);
    out.extend_from_slice(tail);
    out
}

/// The code of reading `bytes` with `read`, refused.
fn refused<T>(bytes: &[u8], read: impl FnOnce(&mut Reader<'_>) -> Result<T>) -> Option<Code> {
    read(&mut Reader::new(bytes, "description")).err().map(|e| e.code)
}

/// Verifies: [DESIGN] RULES.md D25, R-ERR-1: a description whose tag
/// names no type, default, flag, constraint, referential action or
/// check option is SQLCODE -916, never misread.
#[test]
fn unknown_tags_are_corrupt() {
    let corrupt = Some(Code::Corrupt);
    assert_eq!(refused(&[9], data_type), corrupt, "a type");
    assert_eq!(refused(&[2], flag), corrupt, "a flag");
    assert_eq!(refused(&[9], kind), corrupt, "a kind of constraint");
    let column_with = |tag: u8| {
        bytes(
            |out| {
                out.put_str("C");
                put_type(out, &DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Numeric });
                put_flag(out, false);
            },
            &[tag, 0, 0, 0],
        )
    };
    assert_eq!(refused(&column_with(9), column), corrupt, "a default");
    assert!(column(&mut Reader::new(&column_with(0), "column")).is_ok(), "no default, of no domain, collation or generation");
    let foreign_key = |action: u8| {
        bytes(
            |out| {
                out.put_u8(2);
                put_positions(out, [0].iter());
                put_name(out, &QualifiedName { auth: "A".into(), ident: "T".into() });
                put_positions(out, [0].iter());
            },
            &[0, action, 0, 0, 0],
        )
    };
    assert_eq!(refused(&foreign_key(9), kind), corrupt, "an action");
    assert!(kind(&mut Reader::new(&foreign_key(4), "kind")).is_ok(), "RESTRICT");
    let mut alone = foreign_key(3);
    alone.truncate(alone.len().saturating_sub(2));
    put_optional(&mut alone, Some("P"));
    put_optional(&mut alone, None);
    assert_eq!(refused(&alone, kind), corrupt, "a foreign key of one period");
    let view_with = |option: u8| {
        bytes(
            |out| {
                put_name(out, &QualifiedName { auth: "A".into(), ident: "V".into() });
                out.put_u32(0);
                out.put_str("SELECT 1");
            },
            &[option],
        )
    };
    assert_eq!(refused(&view_with(9), view), corrupt, "a check option");
}

/// Verifies: [DESIGN] RULES.md D25, D63: how a column's values are
/// generated reads back as written, of an identity column with its
/// sequence generator, of a generated column, and of a system-generated
/// and a derived self-referencing column; another tag is SQLCODE -916.
#[test]
fn a_columns_generation_reads_back() {
    let t = DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Numeric };
    let sequence = SequenceDesc {
        name: QualifiedName { auth: "A".into(), ident: "T".into() },
        data_type: t.clone(),
        start: 1,
        minimum: 1,
        maximum: 99,
        increment: 2,
        cycle: true,
        epoch: 7,
        origin: 5,
        usage: Vec::new(),
    };
    let system = Generated::SystemReference(sequence.clone());
    let derived = Generated::DerivedReference(vec!["X".into(), "Y".into()]);
    let identity = Generated::Identity(Identity { always: true, sequence });
    let horizon = Horizon::default().invoking(vec![QualifiedName { auth: "A".into(), ident: "F_1".into() }]);
    let expression = Generated::Expression(Generation { text: "K + 1".into(), names: "A".into(), horizon, asynchronous: false });
    for generated in [None, Some(identity), Some(expression), Some(system), Some(derived)] {
        let c =
            ColumnDesc { name: "C".into(), data_type: t.clone(), not_null: true, default: None, domain: None, collation: None, generated };
        let mut out = Vec::new();
        put_column(&mut out, &c);
        assert_eq!(column(&mut Reader::new(&out, "column")).unwrap().generated, c.generated);
        let mut bad = out.clone();
        if let Some(tag) = bad.iter_mut().rev().find(|_| c.generated.is_none()) {
            *tag = 9;
            assert_eq!(refused(&bad, column), Some(Code::Corrupt));
        }
    }
}

/// Verifies: [DESIGN] RULES.md D25: a table's kind reads back as written,
/// persistent or each kind of temporary with its ON COMMIT; a kind of no
/// table is SQLCODE -916.
#[test]
fn a_tables_kind_reads_back() {
    let kinds = [TemporaryKind::Global, TemporaryKind::CreatedLocal, TemporaryKind::Declared];
    let temporary = kinds.into_iter().flat_map(|kind| [true, false].map(|delete_rows| Some(Temporary { kind, delete_rows })));
    for of in std::iter::once(None).chain(temporary) {
        let desc = TableDesc {
            periods: Vec::new(),
            typed: None,
            name: QualifiedName { auth: "A".into(), ident: "T".into() },
            columns: Vec::new(),
            constraints: Vec::new(),
            engine: "rowstore".into(),
            options: Vec::new(),
            generation: 7,
            temporary: of,
            span: 0,
        };
        let mut out = Vec::new();
        put_table(&mut out, &desc);
        let read = table(&mut Reader::new(&out, "table")).unwrap();
        assert_eq!((read.temporary, read.generation), (of, 7));
        // Before the span tag's eight octets, which end the table.
        let last = if of.is_some() { out.len() - 10 } else { out.len() - 9 };
        let mut bad = out.clone();
        bad[last] = 9;
        assert_eq!(refused(&bad, table), Some(Code::Corrupt), "{of:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D25, D140, D144: a property graph's mode,
/// an element table's kind and a GQL graph's type are flags, so a byte 2
/// in any of them is SQLCODE -916, not read as TRUSTED, an edge or a typed
/// graph. Regression test (R-TEST-7): each was read as any nonzero byte.
#[test]
fn graph_flags_are_strict() {
    let corrupt = Some(Code::Corrupt);
    let name = QualifiedName { auth: "A".into(), ident: "G".into() };
    let mode = bytes(
        |out| {
            put_name(out, &name);
            out.put_u32(0);
        },
        &[2],
    );
    assert_eq!(refused(&mode, graph), corrupt, "a mode");
    let edge = bytes(
        |out| {
            put_name(out, &name);
            out.put_u32(1);
            out.put_str("V");
            put_name(out, &name);
        },
        &[2],
    );
    assert_eq!(refused(&edge, graph), corrupt, "a kind of element table");
    let open = bytes(|out| put_name(out, &name), &[2]);
    assert_eq!(refused(&open, gql_graph), corrupt, "a graph type");
}
