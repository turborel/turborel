//! The kinds of type beyond the standard registered with a database
//! (RULES.md D53).

use std::collections::BTreeMap;
use std::sync::Arc;

use super::SqlType;
use crate::error::{Code, Result, SqlError};

/// The kinds of type beyond the standard registered with a database
/// (RULES.md D53), by name. It is cheap to clone, as each snapshot of the
/// definitions, each transaction's undo and each spill holds them.
#[derive(Debug, Clone, Default)]
pub struct TypeRegistry {
    /// The kinds, by name. A registry of no kind holds none and reserves
    /// nothing, as each transaction's and list's begins.
    kinds: Option<Arc<BTreeMap<String, Kind>>>,
    /// The database whose registry it is, as its plug-in host numbers it
    /// (`plugin::Host::owner`), so the types its extensions declare are
    /// its own. It is 0 for none.
    owner: u64,
}

/// A kind of type beyond the standard, by a thin reference, so a
/// `DataType` of it stays small. The hot paths copy and compare types.
pub type Kind = &'static &'static dyn SqlType;

impl TypeRegistry {
    /// The kind named `name`, if one is registered.
    pub fn get(&self, name: &str) -> Option<&'static dyn SqlType> {
        self.kinds.as_ref()?.get(name).map(|k| **k)
    }

    /// The kind named `name`, if one is registered, as a type of it holds
    /// it.
    pub fn kind(&self, name: &str) -> Option<Kind> {
        self.kinds.as_ref()?.get(name).copied()
    }

    /// Each kind registered that declares settings (RULES.md D36).
    pub(crate) fn configurables(&self) -> impl Iterator<Item = &dyn crate::settings::Configurable> {
        self.kinds.iter().flat_map(|kinds| kinds.values()).filter_map(|k| k.configurable())
    }

    /// It, of the database `owner`.
    pub(crate) fn owned_by(self, owner: u64) -> TypeRegistry {
        TypeRegistry { owner, ..self }
    }

    /// Whether it is `other`, or a clone of it, with the same kinds of the
    /// same database. A clone of either is one of the other's.
    pub(crate) fn same(&self, other: &TypeRegistry) -> bool {
        let kinds = match (&self.kinds, &other.kinds) {
            (Some(mine), Some(theirs)) => Arc::ptr_eq(mine, theirs),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        };
        kinds && self.owner == other.owner
    }

    /// The database whose registry it is, 0 for none.
    pub(crate) fn owner(&self) -> u64 {
        self.owner
    }

    /// The names registered, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.kinds.iter().flat_map(|kinds| kinds.keys()).map(String::as_str)
    }

    /// The kinds built in. They are SQL/MM Full-Text's FULLTEXT and
    /// FT_PATTERN (RULES.md D87), VECTOR (RULES.md D93), SQL/MM Spatial's
    /// geometry types (RULES.md D120) and its linear referencing types
    /// [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §15], and UUID (RULES.md
    /// D180). A registration of a type of one of their names is refused.
    pub(crate) fn builtin() -> TypeRegistry {
        let kinds = crate::fulltext::types::types()
            .into_iter()
            .chain(crate::vector::types())
            .chain(crate::geometry::kinds().iter().copied())
            .chain(crate::spatial::lr::sql::kinds().iter().copied())
            .chain(std::iter::once(crate::geometry::tin_element_kind()))
            .chain(std::iter::once(super::uuid::kind()));
        // [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §14, §16, §17] and the
        // types beside them (RULES.md D123).
        let kinds = kinds.chain(crate::geometry::support::kinds().iter().copied());
        let mut all: BTreeMap<String, Kind> = kinds.map(|kind: Kind| (kind.name().to_owned(), kind)).collect();
        // [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §4.2] GEOMETRY names
        // ST_GEOMETRY too, as ISO/IEC 19125-2 and D85 wrote it.
        all.insert(crate::geometry::NAME.to_owned(), crate::geometry::kind_of(crate::geometry::model::Kind::Geometry));
        // [OGC 06-104r4 §7.2.2.2] And each of Simple feature access's
        // names without ST_ the type it names (RULES.md D136).
        for (name, kind) in crate::geometry::sfa::TYPE_NAMES {
            all.insert(name.to_owned(), crate::geometry::kind_of(kind));
        }
        TypeRegistry { kinds: Some(Arc::new(all)), owner: 0 }
    }

    /// Registers `kind`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a kind of its name is registered already.
    pub(crate) fn add(&mut self, kind: &'static dyn SqlType) -> Result<()> {
        if self.kind(kind.name()).is_some() {
            return Err(SqlError::new(Code::Api, format!("[DESIGN] a type {} is registered already", kind.name())));
        }
        let held: Kind = Box::leak(Box::new(kind));
        Arc::make_mut(self.kinds.get_or_insert_with(Arc::default)).insert(kind.name().to_owned(), held);
        Ok(())
    }

    /// \[EXTENSION\] Registers `kind`, an extension's type, as the process
    /// keeps it (RULES.md D223). Itself again is no clash.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if another kind of its name is registered.
    pub(crate) fn add_kind(&mut self, kind: Kind) -> Result<()> {
        let Some(held) = self.kind(kind.name()) else {
            Arc::make_mut(self.kinds.get_or_insert_with(Arc::default)).insert(kind.name().to_owned(), kind);
            return Ok(());
        };
        if std::ptr::eq(held, kind) {
            return Ok(());
        }
        Err(SqlError::new(Code::Api, format!("[DESIGN] a type {} is registered already", kind.name())))
    }

    /// \[EXTENSION\] Takes `kind` away, if it is registered.
    pub(crate) fn remove_kind(&mut self, kind: Kind) {
        if self.kind(kind.name()).is_some_and(|held| std::ptr::eq(held, kind)) {
            Arc::make_mut(self.kinds.get_or_insert_with(Arc::default)).remove(kind.name());
        }
    }
}
