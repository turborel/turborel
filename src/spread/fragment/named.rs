//! \[DESIGN\] (RULES.md D1509) What a part names that a member finds
//! again in its own state, and the values and types it holds. A value is
//! as `value/codec.rs` writes it, and a data type as the catalog's
//! (`value/types/tags.rs`). A value or type of a kind built in, as a
//! geometry or a vector is, goes as the codec writes it, as every member
//! holds its kind. A value or type of a kind a plug-in made, and a large
//! object not held whole in the value, a reference to a store of the
//! asking node's, keep the part home.
//!
//! ```text
//! function:  name (str), its place among those of its name u32, typed (0,
//!            or 1, then its arguments' types, count u32, each a type)
//! collation: name (str), pad u8 (0 PAD SPACE, 1 NO PAD)
//! domain:    name
//! warning:   SQLSTATE (str)
//! ```
//!
//! A function goes only if it is deterministic or ranks (RULES.md
//! D1578), no plug-in registered it, and the asking node's registry
//! holds it under its name (or `typed` gave it of one that does), so
//! the member's gives the same. A function prepared of a call's
//! constants that names what it was prepared from, as a geometry's
//! does, goes as that one, the only one of its name. A JSON query
//! operator's call, XMLEXISTS and XMLQUERY go as what made them, a name
//! of no characters first (`calls.rs`). Any other function made for a
//! call alone, as a regular expression's is, keeps the part home. A
//! collation goes only if it is built in, and a domain is found in the
//! member's catalog, its checks made of its constraints there.

use std::sync::{Arc, OnceLock};

use super::missing;
use super::plan::{Reading, Writer, flag};
use crate::bytes::{Put, Reader};
use crate::catalog::codec::{put_name, qualified};
use crate::error::{Result, SqlState};
use crate::functions::ScalarRef;
use crate::logical::{DomainChecks, Slot};
use crate::value::codec::put_value;
use crate::value::collation::{CollationRef, Pad};
use crate::value::types::TypeRegistry;
use crate::value::types::tags::{data_type, put_type};
use crate::value::{DataType, Value, cast_warned};

/// \[DESIGN\] The deepest arrays, rows and multisets of a value a part
/// holds nest (RULES.md R-CF-6), as the codec reads them.
const MAX_NESTING: usize = 32;

/// What a data type's bytes are, for messages.
const TYPE: &str = "data type of a fragment";

impl Writer<'_> {
    /// Writes `v`. None if a member cannot hold it alone.
    pub(super) fn value(&mut self, v: &Value) -> Option<()> {
        sendable(v, 0).then(|| put_value(self.out, v))
    }

    /// Writes the value the statement gave the `?` `slot`, as its
    /// evaluation gives it. None if it has none, or if casting it to its
    /// type raises an error or a warning, which its rows would raise.
    pub(super) fn slot(&mut self, slot: &Slot) -> Option<()> {
        let given = self.slot_value(slot)?;
        self.value(&given)
    }

    /// The value the statement gave the `?` `slot`, cast to its type. None
    /// as `slot` says.
    pub(super) fn slot_value(&self, slot: &Slot) -> Option<Value> {
        let given = self.db.slots()?.get(slot.index)?;
        if crate::value::held(given, &slot.data_type) {
            return Some(given.clone());
        }
        let (cast, warning) = cast_warned(given.clone(), &slot.data_type).ok()?;
        warning.is_none().then_some(cast)
    }

    /// Writes `t`. None if a plug-in made a kind of it.
    pub(super) fn data_type(&mut self, t: &DataType) -> Option<()> {
        let at = self.out.len();
        put_type(self.out, t);
        // Read back with the built-in kinds alone, which fails of a
        // plug-in's.
        let written = self.out.get(at..)?;
        data_type(&mut Reader::new(written, TYPE).with_types(built_in_kinds())).ok().map(|_| ())
    }

    /// Writes the function `f`. None if it does not go (as the module's
    /// documentation says).
    pub(super) fn function(&mut self, f: &ScalarRef) -> Option<()> {
        let name = f.0.name();
        // Rank goes, its statement's statistics with it (`expr.rs`).
        if self.db.functions.is_plugin(name) || !(f.0.deterministic() || f.0.ranks()) {
            return None;
        }
        // A function made for one call goes as what made it (`calls.rs`).
        if let Some(call) = f.0.per_call() {
            return self.per_call(&call);
        }
        // A function prepared of its constant arguments, as a geometry's
        // is, goes as the one function of its name it was prepared from,
        // which gives the same results. The member's need not be prepared.
        if let Some(of) = f.0.prepared_of() {
            if of.0.name() != name || self.db.functions.scalars(name).len() != 1 {
                return None;
            }
            self.out.put_str(name);
            self.count(0)?;
            self.flag(false);
            return Some(());
        }
        for (at, g) in self.db.functions.scalars(name).iter().enumerate() {
            // A function `typed` gave is the one the first of its name
            // that is given its types gives, as the binder asks them in
            // order; not the same object where the state was copied.
            let typed = f.0.typed_by().filter(|types| g.0.typed(types).is_some_and(|h| h.0.typed_by().as_ref() == Some(types)));
            if !same(&g.0, &f.0) && typed.is_none() {
                continue;
            }
            self.out.put_str(name);
            self.count(at)?;
            self.flag(typed.is_some());
            if let Some(types) = typed {
                self.count(types.len())?;
                types.iter().try_for_each(|t| self.data_type(t))?;
            }
            return Some(());
        }
        None
    }

    /// Writes the collation `c`. None if it is not built in.
    pub(super) fn collation(&mut self, c: &CollationRef) -> Option<()> {
        let name = c.collation.name();
        let ours = self.db.collations.get(name).is_some_and(|held| same(held, &c.collation));
        if !ours || !built_in(name) {
            return None;
        }
        self.out.put_str(name);
        self.out.put_u8(match c.pad {
            Pad::Space => 0,
            Pad::None => 1,
        });
        Some(())
    }

    /// Writes the domain of `checks`. None if the catalog holds no domain
    /// of its name.
    pub(super) fn domain(&mut self, checks: &DomainChecks) -> Option<()> {
        self.db.catalog.domain(&checks.domain)?;
        put_name(self.out, &checks.domain);
        Some(())
    }

    /// Writes the warning `state`.
    pub(super) fn warning(&mut self, state: SqlState) {
        self.out.put_str(state.as_str());
    }
}

impl Reading<'_> {
    /// The function `r` names next, as the member's registry holds it.
    ///
    /// # Errors
    ///
    /// As `fragment::decode`, if the registry holds no such function or a
    /// plug-in's of its name.
    pub(super) fn function(&self, r: &mut Reader<'_>) -> Result<ScalarRef> {
        let name = r.str()?;
        if name.is_empty() {
            return self.per_call(r);
        }
        let at = super::plan::position(r)?;
        let asked = if flag(r)? {
            let mut types = Vec::new();
            for _ in 0..r.u32()? {
                types.push(data_type(r)?);
            }
            Some(types)
        } else {
            None
        };
        let functions = &self.db.functions;
        let found = functions.scalars(&name).get(at).cloned().filter(|_| !functions.is_plugin(&name));
        let Some(f) = found else { return Err(missing(&format!("function {name}"))) };
        let Some(types) = asked else { return Ok(f) };
        f.0.typed(&types).ok_or_else(|| missing(&format!("function {name} of its arguments' types")))
    }

    /// The collation `r` names next, as the member holds it.
    ///
    /// # Errors
    ///
    /// As `fragment::decode`, if it holds no such built-in collation.
    pub(super) fn collation(&self, r: &mut Reader<'_>) -> Result<CollationRef> {
        let name = r.str()?;
        let pad = match r.u8()? {
            0 => Pad::Space,
            1 => Pad::None,
            other => return Err(r.corrupt(&format!("no pad characteristic has tag {other}"))),
        };
        let found = self.db.collations.get(&name).filter(|_| built_in(&name));
        let Some(collation) = found else { return Err(missing(&format!("collation {name}"))) };
        Ok(CollationRef { collation: Arc::clone(collation), pad })
    }

    /// The checks of the domain `r` names next, made of its constraints in
    /// the member's catalog.
    ///
    /// # Errors
    ///
    /// As `fragment::decode`, if the catalog holds no such domain, and as
    /// binding its checks fails.
    pub(super) fn domain(&self, r: &mut Reader<'_>) -> Result<Arc<DomainChecks>> {
        let name = qualified(r)?;
        let Some(domain) = self.db.catalog.domain(&name) else { return Err(missing(&format!("domain {name}"))) };
        Ok(Arc::new(DomainChecks { domain: name, checks: self.db.cast_checks(domain)? }))
    }
}

/// The warning `r` holds next.
pub(super) fn warning(r: &mut Reader<'_>) -> Result<SqlState> {
    let text = r.str()?;
    SqlState::parse(&text).ok_or_else(|| r.corrupt(&format!("{text} is no SQLSTATE of a warning")))
}

/// Whether `a` and `b` are the same object, of their addresses alone.
fn same<T: ?Sized>(a: &Arc<T>, b: &Arc<T>) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b))
}

/// Whether the collation `name` is built in, the same on every member.
fn built_in(name: &str) -> bool {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    let names = NAMES.get_or_init(|| crate::value::collation::builtin().iter().map(|c| c.name().to_owned()).collect());
    names.iter().any(|n| n == name)
}

/// Whether a member holds `v` alone, `depth` within its arrays and rows.
/// It does not hold a plug-in's kind of value, nor a large object, or an
/// XML value, not held whole in it.
fn sendable(v: &Value, depth: usize) -> bool {
    let within = |parts: &[Value]| depth < MAX_NESTING && parts.iter().all(|p| sendable(p, depth.saturating_add(1)));
    match v {
        Value::Null
        | Value::Char(_)
        | Value::Exact(_)
        | Value::Approx(_)
        | Value::DecFloat(_)
        | Value::Binary(_)
        | Value::Bool(_)
        | Value::Datetime(_)
        | Value::Interval(_)
        | Value::Reference(_)
        | Value::Json(_) => true,
        Value::Lob(lob) => lob.inline().is_some(),
        Value::Xml(x) => x.lob().is_ok_and(|lob| lob.inline().is_some()),
        Value::Array(parts) | Value::Multiset(parts) | Value::Row(parts) => within(parts),
        Value::Structured(s) => within(&s.attributes) && s.key.as_ref().is_none_or(|k| within(std::slice::from_ref(k))),
        // No plug-in registers a type of a built-in kind's name.
        Value::Extension(e) => built_in_kinds().get(e.kind.name()).is_some(),
    }
}

/// The kinds built in, which every member holds as this one does
/// (`TypeRegistry::builtin`), and among which a part's values and types
/// are read, and the rows a member gives of one (`parts::wire`).
pub(crate) fn built_in_kinds() -> &'static TypeRegistry {
    static KINDS: OnceLock<TypeRegistry> = OnceLock::new();
    KINDS.get_or_init(TypeRegistry::builtin)
}
