//! \[EXTENSION\] RULES.md D3030 The privileges granted on a schema's future
//! objects, its tables, views or sequence generators created from now on.
//! Each is kept as one descriptor of one privilege, as SQL-92 keeps a
//! privilege on a table [ISO/IEC 9075:1992 §10.3], with its grantor,
//! grantee and whether it is grantable. Each object created in the schema
//! is granted those whose grantor holds them on it with grant option, in
//! the statement that creates it (`db/future.rs`).
//!
//! ```text
//! future privileges: count u32, each grantor (str), grantee (0 PUBLIC, or
//!                    1 and str), schema (str), kind u8 (0 tables, 1
//!                    views, 2 sequences), action u8 (FutureAction's
//!                    order, from 0), grantable u8
//! wide ones:         count u32, each grantor (str), grantee (0 PUBLIC, or
//!                    1 and str), scope u8 (0 all schemas, or 1 and the
//!                    owner (str) of the schemas), kind u8, action u8,
//!                    grantable u8
//! ```
//!
//! The first list holds those of one schema, the second those of every
//! schema or of every schema an identifier owns (RULES.md D3250). A
//! checkpoint's image keeps the first after the default roles and the
//! second last of all, so an image written before either ends before it
//! and reads whole, with none of its grants (`db/image.rs`, RULES.md
//! D3037, D3257).

use crate::ast::{SchemaObjects, SchemaScope};
use crate::bytes::{Put, Reader, count_of};
use crate::error::Result;

/// \[EXTENSION\] RULES.md D3031 A privilege on a schema's future objects,
/// of those an object of its kind takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FutureAction {
    /// SELECT, of a table or a view.
    Select,
    /// INSERT, on every column, of a table or a view.
    Insert,
    /// UPDATE, on every column, of a table or a view.
    Update,
    /// DELETE, of a table or a view.
    Delete,
    /// REFERENCES, on every column, of a table or a view.
    References,
    /// TRIGGER, of a table or a view [ISO/IEC 9075-2:2023 §12.3].
    Trigger,
    /// USAGE, of a sequence generator [ISO/IEC 9075-2:2023 §12.3].
    Usage,
}

impl FutureAction {
    /// Every action, in the order their stored tags count.
    pub const ALL: [FutureAction; 7] = [
        FutureAction::Select,
        FutureAction::Insert,
        FutureAction::Update,
        FutureAction::Delete,
        FutureAction::References,
        FutureAction::Trigger,
        FutureAction::Usage,
    ];

    /// The actions an object of `kind` takes, those ALL PRIVILEGES names.
    pub fn of(kind: SchemaObjects) -> &'static [FutureAction] {
        match kind {
            SchemaObjects::Tables | SchemaObjects::Views => TABLED,
            SchemaObjects::Sequences => &[FutureAction::Usage],
        }
    }

    /// Its name, as a statement writes it and the Information Schema shows
    /// it.
    pub const fn name(self) -> &'static str {
        match self {
            FutureAction::Select => "SELECT",
            FutureAction::Insert => "INSERT",
            FutureAction::Update => "UPDATE",
            FutureAction::Delete => "DELETE",
            FutureAction::References => "REFERENCES",
            FutureAction::Trigger => "TRIGGER",
            FutureAction::Usage => "USAGE",
        }
    }
}

/// The actions of a table or a view, every one but USAGE.
const TABLED: &[FutureAction] = &[
    FutureAction::Select,
    FutureAction::Insert,
    FutureAction::Update,
    FutureAction::Delete,
    FutureAction::References,
    FutureAction::Trigger,
];

/// \[EXTENSION\] RULES.md D3030, D3250 One privilege on the future objects
/// of one kind of one schema, or of many, granted by one authorization
/// identifier to one grantee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FutureGrant {
    /// The `<authorization identifier>` that granted it.
    pub grantor: String,
    /// The grantee, an `<authorization identifier>`, or none for PUBLIC.
    pub grantee: Option<String>,
    /// The schemas whose objects take it.
    pub scope: SchemaScope,
    /// The kind of object that takes it.
    pub kind: SchemaObjects,
    /// The privilege.
    pub action: FutureAction,
    /// WITH GRANT OPTION, so its grantee may grant it in turn, on the
    /// future objects and on each object as it is created.
    pub grantable: bool,
}

/// The stored tag of `kind`.
const fn kind_tag(kind: SchemaObjects) -> u8 {
    match kind {
        SchemaObjects::Tables => 0,
        SchemaObjects::Views => 1,
        SchemaObjects::Sequences => 2,
    }
}

/// The kinds, in the order their stored tags count.
const KINDS: [SchemaObjects; 3] = [SchemaObjects::Tables, SchemaObjects::Views, SchemaObjects::Sequences];

/// Writes the grants of one schema in `grants`, the first list above.
pub(crate) fn put_future_grants(out: &mut Vec<u8>, grants: &[FutureGrant]) {
    put_list(out, grants.iter().filter(|g| g.scope.schema().is_some()).collect());
}

/// Writes the grants of many schemas in `grants`, the second list above.
pub(crate) fn put_wide_future_grants(out: &mut Vec<u8>, grants: &[FutureGrant]) {
    put_list(out, grants.iter().filter(|g| g.scope.schema().is_none()).collect());
}

/// Writes `list` with its count, each scope as its list's layout says.
fn put_list(out: &mut Vec<u8>, list: Vec<&FutureGrant>) {
    out.put_u32(count_of(list.len()));
    for g in list {
        out.put_str(&g.grantor);
        put_optional(out, g.grantee.as_deref());
        match &g.scope {
            SchemaScope::Schema(s) => out.put_str(s),
            SchemaScope::All => out.put_u8(0),
            SchemaScope::OwnedBy(u) => put_optional(out, Some(u)),
        }
        out.put_u8(kind_tag(g.kind));
        let action = FutureAction::ALL.iter().position(|a| *a == g.action).unwrap_or_default();
        out.put_u8(u8::try_from(action).unwrap_or_default());
        out.put_u8(u8::from(g.grantable));
    }
}

/// Writes `text` as 0 for none, or 1 and the string.
fn put_optional(out: &mut Vec<u8>, text: Option<&str>) {
    out.put_u8(u8::from(text.is_some()));
    if let Some(text) = text {
        out.put_str(text);
    }
}

/// The grants `put_future_grants` wrote, or none of an older image that
/// ends before them (RULES.md D3037).
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon, or a tag or flag is not one
/// written.
pub(crate) fn future_grants(r: &mut Reader<'_>) -> Result<Vec<FutureGrant>> {
    list(r, false)
}

/// The grants `put_wide_future_grants` wrote, or none of an older image
/// that ends before them (RULES.md D3257).
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon, or a tag or flag is not one
/// written.
pub(crate) fn wide_future_grants(r: &mut Reader<'_>) -> Result<Vec<FutureGrant>> {
    list(r, true)
}

/// A list of grants, the second if `wide`, or none if the bytes end first.
fn list(r: &mut Reader<'_>, wide: bool) -> Result<Vec<FutureGrant>> {
    if r.at_end() {
        return Ok(Vec::new());
    }
    (0..r.u32()?).map(|_| future_grant(r, wide)).collect()
}

/// One grant of the first list, or of the second if `wide`.
fn future_grant(r: &mut Reader<'_>, wide: bool) -> Result<FutureGrant> {
    let grantor = r.str()?;
    let grantee = if flag(r)? { Some(r.str()?) } else { None };
    let scope = if !wide {
        SchemaScope::Schema(r.str()?)
    } else if flag(r)? {
        SchemaScope::OwnedBy(r.str()?)
    } else {
        SchemaScope::All
    };
    let kind = KINDS.get(usize::from(r.u8()?)).copied().ok_or_else(|| r.corrupt("a future privilege's kind is not known"))?;
    let action =
        FutureAction::ALL.get(usize::from(r.u8()?)).copied().ok_or_else(|| r.corrupt("a future privilege's action is not known"))?;
    Ok(FutureGrant { grantor, grantee, scope, kind, action, grantable: flag(r)? })
}

/// A flag, 0 or 1.
fn flag(r: &mut Reader<'_>) -> Result<bool> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(r.corrupt("a future privilege's flag is neither 0 nor 1")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;

    fn grant(grantee: Option<&str>, kind: SchemaObjects, action: FutureAction) -> FutureGrant {
        let scope = SchemaScope::Schema("S".into());
        FutureGrant { grantor: "ANN".into(), grantee: grantee.map(str::to_owned), scope, kind, action, grantable: true }
    }

    /// Verifies: [EXTENSION] RULES.md D3030, D3037. The future privileges
    /// read back as written, a grantee and PUBLIC, each kind and each
    /// action. Bytes that end before them read as none, and a kind, an
    /// action or a flag not written is refused with SQLCODE -916.
    #[test]
    fn future_privileges_read_back_as_written() {
        let mut written = vec![grant(None, SchemaObjects::Sequences, FutureAction::Usage)];
        let kinds = [SchemaObjects::Tables, SchemaObjects::Views].into_iter().cycle();
        for ((action, kind), grantable) in FutureAction::ALL.into_iter().zip(kinds).zip([true, false].into_iter().cycle()) {
            written.push(FutureGrant { grantable, ..grant(Some("R"), kind, action) });
        }
        let mut out = Vec::new();
        put_future_grants(&mut out, &written);
        assert_eq!(future_grants(&mut Reader::new(&out, "test")).unwrap(), written);
        assert_eq!(future_grants(&mut Reader::new(&[], "test")).unwrap(), Vec::new());
        let mut one = Vec::new();
        put_future_grants(&mut one, &written[..1]);
        // The kind, the action and the grantable flag are its last bytes.
        let [.., kind, action, flag] = one.as_slice() else { panic!("too short") };
        assert_eq!((*kind, *action, *flag), (2, 6, 1));
        let body = &one[..one.len().checked_sub(3).unwrap()];
        for bad in [[9, 6, 1], [2, 9, 1], [2, 6, 2]] {
            let broken = [body, bad.as_slice()].concat();
            let refused = future_grants(&mut Reader::new(&broken, "test")).unwrap_err();
            assert_eq!(refused.code, Code::Corrupt, "{bad:?}");
        }
    }

    /// Verifies: [EXTENSION] RULES.md D3250, D3257. The privileges on the
    /// future objects of every schema and of the schemas an identifier
    /// owns read back as written, after those of one schema. A scope tag
    /// not written is refused with SQLCODE -916.
    #[test]
    fn wide_future_privileges_read_back_as_written() {
        let all = FutureGrant { scope: SchemaScope::All, ..grant(Some("R"), SchemaObjects::Tables, FutureAction::Select) };
        let owned = FutureGrant { scope: SchemaScope::OwnedBy("U".into()), ..grant(None, SchemaObjects::Views, FutureAction::Trigger) };
        let one = grant(Some("R"), SchemaObjects::Sequences, FutureAction::Usage);
        let written = vec![one, all, owned];
        let mut out = Vec::new();
        put_future_grants(&mut out, &written);
        put_wide_future_grants(&mut out, &written);
        let mut r = Reader::new(&out, "test");
        assert_eq!([future_grants(&mut r).unwrap(), wide_future_grants(&mut r).unwrap()].concat(), written);
        let mut wide = Vec::new();
        put_wide_future_grants(&mut wide, &written[1..2]);
        // One wide grant: its scope tag follows the grantor ANN and the
        // grantee R.
        let tag = 4 + (4 + 3) + 1 + (4 + 1);
        assert_eq!(wide.get(tag), Some(&0), "all schemas");
        wide[tag] = 2;
        assert_eq!(wide_future_grants(&mut Reader::new(&wide, "test")).unwrap_err().code, Code::Corrupt);
    }

    /// Verifies: [EXTENSION] RULES.md D3031. ALL PRIVILEGES on future
    /// tables or views is each action but USAGE, and on future sequence
    /// generators USAGE alone.
    #[test]
    fn all_privileges_are_those_of_the_kind() {
        assert_eq!(FutureAction::of(SchemaObjects::Tables).len(), 6);
        assert!(!FutureAction::of(SchemaObjects::Views).contains(&FutureAction::Usage));
        assert_eq!(FutureAction::of(SchemaObjects::Sequences), &[FutureAction::Usage]);
        assert_eq!(FutureAction::ALL.map(FutureAction::name).join(","), "SELECT,INSERT,UPDATE,DELETE,REFERENCES,TRIGGER,USAGE");
    }
}
