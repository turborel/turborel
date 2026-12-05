//! \[EXTENSION\] RULES.md D3580 The remarks on named objects, as COMMENT ON
//! sets them (`db/comments.rs`). Each is kept under the kind of object it
//! is on, the object's name and, of a column or a constraint, the part's
//! name, and is a text of its own. No standard has them, and the
//! Information Schema shows them as REMARKS (`system/definition/remarks.rs`).
//!
//! ```text
//! remarks: count u32, each kind u8 (CommentKind's tag), schema (str),
//!          name (str), part (str), text (str)
//! ```
//!
//! A checkpoint's image keeps them last of all, so an image written before
//! there were any ends before them and reads whole, with none (`db/image.rs`,
//! RULES.md D3582). A name or part a kind has none of is written empty, as
//! no identifier is [ISO/IEC 9075:1992 §5.2].

use std::collections::BTreeMap;

use super::QualifiedName;
use crate::bytes::{Put, Reader, count_of};
use crate::error::Result;

/// \[EXTENSION\] RULES.md D3581 The kinds of object a remark is on. Each has
/// its tag as an image keeps it, and the OBJECT_TYPE DEFINITION_SCHEMA.REMARKS
/// names it by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CommentKind {
    /// A schema, by its name alone.
    Schema,
    /// A base table or a view, whose names are one space.
    Table,
    /// A column of a table or a view, its name the part.
    Column,
    /// A table constraint, by its table, its name the part.
    TableConstraint,
    /// A domain constraint, by its domain, its name the part.
    DomainConstraint,
    /// An assertion.
    Assertion,
    /// A domain.
    Domain,
    /// A collation a `<collation definition>` made.
    Collation,
    /// A sequence generator.
    Sequence,
    /// A user-defined type, distinct or structured.
    Type,
    /// An SQL-invoked routine, by its specific name.
    Routine,
    /// A trigger.
    Trigger,
    /// An SQL-server module.
    Module,
    /// An index, by its name alone, as indexes have one space of names.
    Index,
    /// A property graph.
    PropertyGraph,
    /// A graph type.
    GraphType,
    /// A GQL graph.
    GqlGraph,
    /// An embedding model.
    Model,
    /// A vector pipeline.
    Pipeline,
    /// An extension, by its name alone.
    Extension,
    /// A registered XML Schema.
    XmlSchema,
    /// A registered XQuery module.
    XQueryModule,
    /// A role, by its name alone.
    Role,
    /// A user, by its name alone.
    User,
    /// The database itself, of no name.
    Database,
}

impl CommentKind {
    /// Every kind, in the order of its tag, which counts from 1.
    pub const ALL: [CommentKind; 25] = [
        CommentKind::Schema,
        CommentKind::Table,
        CommentKind::Column,
        CommentKind::TableConstraint,
        CommentKind::DomainConstraint,
        CommentKind::Assertion,
        CommentKind::Domain,
        CommentKind::Collation,
        CommentKind::Sequence,
        CommentKind::Type,
        CommentKind::Routine,
        CommentKind::Trigger,
        CommentKind::Module,
        CommentKind::Index,
        CommentKind::PropertyGraph,
        CommentKind::GraphType,
        CommentKind::GqlGraph,
        CommentKind::Model,
        CommentKind::Pipeline,
        CommentKind::Extension,
        CommentKind::XmlSchema,
        CommentKind::XQueryModule,
        CommentKind::Role,
        CommentKind::User,
        CommentKind::Database,
    ];

    /// Its tag, as an image keeps it.
    pub fn tag(self) -> u8 {
        let at = CommentKind::ALL.iter().position(|k| *k == self).unwrap_or_default();
        u8::try_from(at.saturating_add(1)).unwrap_or_default()
    }

    /// The kind of tag `tag`, if it is one.
    pub fn of_tag(tag: u8) -> Option<CommentKind> {
        CommentKind::ALL.get(usize::from(tag).checked_sub(1)?).copied()
    }

    /// The OBJECT_TYPE of DEFINITION_SCHEMA.REMARKS of a remark of the kind,
    /// which the Information Schema's views look for.
    pub fn object_type(self) -> &'static str {
        match self {
            CommentKind::Schema => "SCHEMA",
            CommentKind::Table => "TABLE",
            CommentKind::Column => "COLUMN",
            CommentKind::TableConstraint => "TABLE CONSTRAINT",
            CommentKind::DomainConstraint => "DOMAIN CONSTRAINT",
            CommentKind::Assertion => "ASSERTION",
            CommentKind::Domain => "DOMAIN",
            CommentKind::Collation => "COLLATION",
            CommentKind::Sequence => "SEQUENCE",
            CommentKind::Type => "USER-DEFINED TYPE",
            CommentKind::Routine => "ROUTINE",
            CommentKind::Trigger => "TRIGGER",
            CommentKind::Module => "MODULE",
            CommentKind::Index => "INDEX",
            CommentKind::PropertyGraph => "PROPERTY GRAPH",
            CommentKind::GraphType => "GRAPH TYPE",
            CommentKind::GqlGraph => "GRAPH",
            CommentKind::Model => "EMBEDDING MODEL",
            CommentKind::Pipeline => "VECTOR PIPELINE",
            CommentKind::Extension => "EXTENSION",
            CommentKind::XmlSchema => "XML SCHEMA",
            CommentKind::XQueryModule => "XQUERY MODULE",
            CommentKind::Role => "ROLE",
            CommentKind::User => "USER",
            CommentKind::Database => "DATABASE",
        }
    }
}

/// \[EXTENSION\] What a remark is on: its kind, the object's name, and the
/// name of its column or constraint, empty of any other kind. A schema's
/// name is in `name.auth`, its `ident` empty, and a name of no schema, an
/// index's, an extension's, a role's or a user's, is in `name.ident`, its
/// `auth` empty. The database's is both empty.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommentKey {
    /// The kind of object.
    pub kind: CommentKind,
    /// The object's name, or its table's or domain's.
    pub name: QualifiedName,
    /// The column's or constraint's name, or empty.
    pub part: String,
}

impl CommentKey {
    /// The key of the object of `kind` named `name`, of no part.
    pub fn of(kind: CommentKind, name: QualifiedName) -> CommentKey {
        CommentKey { kind, name, part: String::new() }
    }

    /// The key of the object of `kind` of no schema, named `ident`.
    pub fn unqualified(kind: CommentKind, ident: &str) -> CommentKey {
        CommentKey::of(kind, QualifiedName { auth: String::new(), ident: ident.to_owned() })
    }
}

/// \[EXTENSION\] The remarks, in the order of their keys, so an image of
/// the same remarks is the same bytes (RULES.md D1164).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comments(BTreeMap<CommentKey, String>);

impl Comments {
    /// The remark on `key`, if it has one.
    pub fn get(&self, key: &CommentKey) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    /// Sets the remark on `key` to `text`, or takes it away if `text` is
    /// none or empty (RULES.md D3580).
    pub fn set(&mut self, key: CommentKey, text: Option<&str>) {
        match text.filter(|t| !t.is_empty()) {
            Some(t) => {
                self.0.insert(key, t.to_owned());
            }
            None => {
                self.0.remove(&key);
            }
        }
    }

    /// Each remark, in the order of its key.
    pub fn iter(&self) -> impl Iterator<Item = (&CommentKey, &str)> {
        self.0.iter().map(|(k, t)| (k, t.as_str()))
    }

    /// How many there are.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Keeps only the remarks whose keys `keep` is true of. Returns whether
    /// it took any away.
    pub fn retain(&mut self, keep: impl Fn(&CommentKey) -> bool) -> bool {
        let before = self.0.len();
        self.0.retain(|k, _| keep(k));
        self.0.len() != before
    }

    /// \[EXTENSION\] RULES.md D3583 Moves the remarks on table `old`, on
    /// its columns and on its constraints, to the table `new`, as RENAME TO
    /// renames it.
    pub fn renamed_table(&mut self, old: &QualifiedName, new: &QualifiedName) {
        let of_table = |k: &CommentKey| matches!(k.kind, CommentKind::Table | CommentKind::Column | CommentKind::TableConstraint);
        self.moved(|k| of_table(k) && k.name == *old, |k| CommentKey { name: new.clone(), ..k.clone() });
    }

    /// \[EXTENSION\] RULES.md D3583 Moves the remark on column `old` of
    /// `table` to its column `new`, as RENAME COLUMN renames it.
    pub fn renamed_column(&mut self, table: &QualifiedName, (old, new): (&str, &str)) {
        let column = |k: &CommentKey| k.kind == CommentKind::Column && k.name == *table && k.part == old;
        self.moved(column, |k| CommentKey { part: new.to_owned(), ..k.clone() });
    }

    /// Gives each remark whose key `moving` is true of the key `to` makes
    /// of it.
    fn moved(&mut self, moving: impl Fn(&CommentKey) -> bool, to: impl Fn(&CommentKey) -> CommentKey) {
        let keys: Vec<CommentKey> = self.0.keys().filter(|k| moving(k)).cloned().collect();
        for key in keys {
            if let Some(text) = self.0.remove(&key) {
                self.0.insert(to(&key), text);
            }
        }
    }
}

/// Writes `comments` as the layout above says.
pub(crate) fn put_comments(out: &mut Vec<u8>, comments: &Comments) {
    out.put_u32(count_of(comments.len()));
    for (key, text) in comments.iter() {
        out.put_u8(key.kind.tag());
        out.put_str(&key.name.auth);
        out.put_str(&key.name.ident);
        out.put_str(&key.part);
        out.put_str(text);
    }
}

/// The remarks `put_comments` wrote, or none of an older image that ends
/// before them (RULES.md D3582).
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon, a kind's tag is not one
/// written, or a remark is empty, which none is kept.
pub(crate) fn comments(r: &mut Reader<'_>) -> Result<Comments> {
    let mut read = Comments::default();
    if r.at_end() {
        return Ok(read);
    }
    for _ in 0..r.u32()? {
        let kind = CommentKind::of_tag(r.u8()?).ok_or_else(|| r.corrupt("a remark's kind is not known"))?;
        let name = QualifiedName { auth: r.str()?, ident: r.str()? };
        let key = CommentKey { kind, name, part: r.str()? };
        let text = r.str()?;
        if text.is_empty() {
            return Err(r.corrupt("a remark is empty"));
        }
        read.0.insert(key, text);
    }
    Ok(read)
}

// Unit tests. The remarks read back as written, are moved with a table or
// column renamed, and malformed ones are refused (RULES.md R-TEST-1,
// R-TEST-2).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;

    fn name(auth: &str, ident: &str) -> QualifiedName {
        QualifiedName { auth: auth.into(), ident: ident.into() }
    }

    /// Verifies: [EXTENSION] RULES.md D3580, D3581, D3582. A remark of
    /// each kind reads back as written, its kind's tag the one of its
    /// place in `ALL` from 1. Bytes that end before the list read as none.
    /// A tag not written (0, or past the last) and an empty remark are
    /// refused with SQLCODE -916.
    #[test]
    fn remarks_read_back_as_written() {
        let mut written = Comments::default();
        for (i, kind) in CommentKind::ALL.into_iter().enumerate() {
            assert_eq!(CommentKind::of_tag(kind.tag()), Some(kind));
            assert_eq!(usize::from(kind.tag()), i + 1);
            written.set(CommentKey { kind, name: name("S", &format!("O{i}")), part: format!("P{i}") }, Some("said"));
        }
        let mut out = Vec::new();
        put_comments(&mut out, &written);
        assert_eq!(comments(&mut Reader::new(&out, "test")).unwrap(), written);
        assert!(comments(&mut Reader::new(&[], "test")).unwrap().is_empty());
        assert_eq!((CommentKind::of_tag(0), CommentKind::of_tag(26)), (None, None));
        let mut one = Comments::default();
        one.set(CommentKey::unqualified(CommentKind::Role, "R"), Some("x"));
        let mut bytes = Vec::new();
        put_comments(&mut bytes, &one);
        let mut unknown = bytes.clone();
        unknown[4] = 26;
        let mut empty = bytes.clone();
        let last = empty.len() - 1;
        empty.truncate(last - 4);
        empty.extend_from_slice(&0_u32.to_le_bytes());
        for bad in [unknown, empty, bytes[..bytes.len() - 1].to_vec()] {
            assert_eq!(comments(&mut Reader::new(&bad, "test")).err().map(|e| e.code), Some(Code::Corrupt));
        }
    }

    /// Verifies: [EXTENSION] RULES.md D3580, D3583. NULL and '' take a
    /// remark away, and another text replaces it. A table renamed takes
    /// the remarks on it, its columns and its constraints, and no other
    /// table's or kind's; a column renamed takes its own alone.
    #[test]
    fn remarks_are_replaced_removed_and_moved_by_a_rename() {
        let (t, u) = (name("S", "T"), name("S", "U"));
        let mut c = Comments::default();
        let column = |table: &QualifiedName, part: &str| CommentKey { kind: CommentKind::Column, name: table.clone(), part: part.into() };
        c.set(CommentKey::of(CommentKind::Table, t.clone()), Some("t"));
        c.set(column(&t, "A"), Some("a"));
        c.set(column(&t, "B"), Some("b"));
        c.set(CommentKey { kind: CommentKind::TableConstraint, name: t.clone(), part: "K".into() }, Some("k"));
        c.set(CommentKey::of(CommentKind::Sequence, t.clone()), Some("s"));
        c.set(CommentKey::of(CommentKind::Table, name("S", "V")), Some("v"));
        c.renamed_table(&t, &u);
        assert_eq!(c.get(&CommentKey::of(CommentKind::Table, u.clone())), Some("t"));
        assert_eq!((c.get(&column(&u, "A")), c.get(&column(&t, "A"))), (Some("a"), None));
        assert_eq!(c.get(&CommentKey { kind: CommentKind::TableConstraint, name: u.clone(), part: "K".into() }), Some("k"));
        assert_eq!(c.get(&CommentKey::of(CommentKind::Sequence, t.clone())), Some("s"), "another kind of the name");
        assert_eq!(c.get(&CommentKey::of(CommentKind::Table, name("S", "V"))), Some("v"), "another table");
        c.renamed_column(&u, ("A", "Z"));
        assert_eq!((c.get(&column(&u, "Z")), c.get(&column(&u, "A")), c.get(&column(&u, "B"))), (Some("a"), None, Some("b")));
        c.set(column(&u, "Z"), Some("z"));
        assert_eq!(c.get(&column(&u, "Z")), Some("z"));
        c.set(column(&u, "Z"), Some(""));
        c.set(column(&u, "B"), None);
        assert_eq!((c.get(&column(&u, "Z")), c.get(&column(&u, "B")), c.len()), (None, None, 4));
        assert!(c.retain(|k| k.kind != CommentKind::Sequence) && !c.retain(|_| true));
    }
}
