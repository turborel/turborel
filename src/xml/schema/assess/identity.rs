//! The validation root's ID/IDREF table [Schema1 §3.15.5, §3.3.4
//! cvc-id], and identity constraints [Schema1 §3.11.4
//! cvc-identity-constraint], checked over the tree validation made. Each
//! constraint's selector and fields are evaluated from each element whose
//! declaration has it, and the fields' typed values [XQueryDM §3.3.1.2]
//! are its key-sequences. Key-sequences are compared by the equality keys of their
//! values (`xml::equality_key`), hashed, so a constraint of many targets
//! is checked in time near its targets' number, not its square.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use super::super::component::{ConstraintId, ElementId, IdentityCategory, IdentityConstraint, Schema};
use super::super::xpath::{Path, Step as PathStep};
use super::{Failure, Step};
use crate::xml::{Atomic, EqualityKey, Kind, NodeId, Tree, Typing, equality_key};

/// The IDs and IDREFs of what was validated [Schema1 §3.15.5], with how
/// many times each ID came, and each IDREF.
#[derive(Debug, Default)]
pub(super) struct Ids {
    ids: BTreeMap<String, usize>,
    refs: Vec<String>,
}

impl Ids {
    /// ID `value` met.
    pub fn id(&mut self, value: &str) {
        let n = self.ids.entry(value.to_owned()).or_default();
        *n = n.saturating_add(1);
    }

    /// IDREF `value` met.
    pub fn idref(&mut self, value: &str) {
        self.refs.push(value.to_owned());
    }

    /// [Schema1 §3.3.4 cvc-id] Validation Root Valid (ID/IDREF). Every
    /// IDREF must be an ID \[1\], and no ID may come twice \[2\].
    pub fn check(&self) -> Step<()> {
        if let Some(r) = self.refs.iter().find(|r| !self.ids.contains_key(*r)) {
            return Err(Failure::new("[Schema1 §3.3.4 cvc-id.1]", format!("IDREF '{r}' is no ID")).into());
        }
        if let Some((id, _)) = self.ids.iter().find(|(_, n)| **n > 1) {
            return Err(Failure::new("[Schema1 §3.3.4 cvc-id.2]", format!("ID '{id}' is given twice")).into());
        }
        Ok(())
    }
}

/// A key-sequence [Schema1 §3.11.4 clause 3], the typed value of each
/// field.
type KeySequence = Vec<Vec<Atomic>>;

/// The key of a key-sequence, each field's values' equality keys. Two
/// key-sequences are equal member for member, as Equal in [Schema2
/// §4.2.1] compares values, exactly when their keys are. A key-sequence
/// with a value of no key has none (`keyed`), as it is equal to none.
#[derive(Debug, Clone)]
struct Key(Vec<Vec<EqualityKey>>);

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        #[cfg(test)]
        COMPARED.with(|c| c.set(c.get().saturating_add(1)));
        self.0 == other.0
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

#[cfg(test)]
thread_local! {
    /// How many times two keys were compared on this thread, so a test
    /// measures the work of checking a constraint, not its time.
    static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times two keys were compared on this thread so far.
#[cfg(test)]
pub(super) fn compared() -> usize {
    COMPARED.with(std::cell::Cell::get)
}

/// The key of `k`.
fn keyed(k: &KeySequence) -> Option<Key> {
    k.iter().map(|field| field.iter().map(equality_key).collect::<Option<Vec<_>>>()).collect::<Option<_>>().map(Key)
}

/// [Schema1 §3.11.5] A node table, each key-sequence's key and its node.
/// The node is none if two nodes have the key, as such a pair is not in
/// the table.
type Table = HashMap<Key, Option<NodeId>>;

/// The keyed qualified nodes of a key or unique at an element, kept once
/// found, as the node table of each element above it that refers to the
/// key holds them again.
type Found = HashMap<(NodeId, ConstraintId), Vec<(NodeId, Key)>>;

/// [Schema1 §3.11.4 cvc-identity-constraint] Every identity constraint of
/// each element of `tree` validated by a declaration, `decls`, satisfied.
pub(super) fn check(schema: &Schema, tree: &Tree, decls: &[(NodeId, ElementId)]) -> Step<()> {
    let mut found = Found::new();
    for &(element, decl) in decls {
        let Some(d) = schema.element(decl) else { continue };
        for &c in &d.constraints {
            let Some(constraint) = schema.constraint(c) else { continue };
            satisfied(schema, (tree, decls), element, constraint, &mut found)?;
        }
    }
    Ok(())
}

/// [Schema1 §3.11.4] Whether `element` satisfies `constraint`.
fn satisfied(
    schema: &Schema,
    (tree, decls): (&Tree, &[(NodeId, ElementId)]),
    element: NodeId,
    constraint: &IdentityConstraint,
    found: &mut Found,
) -> Step<()> {
    let fail = |clause: &str, why: &str| {
        Failure::new(&format!("[Schema1 §3.11.4 cvc-identity-constraint.{clause}]"), format!("{} {why}", constraint.name.text()))
    };
    let (targets, qualified) = node_sets(schema, (tree, decls), element, constraint)?;
    match constraint.category {
        IdentityCategory::Unique => unique(&qualified).then_some(()).ok_or_else(|| fail("4.1", "is not unique").into()),
        IdentityCategory::Key => {
            if qualified.len() != targets {
                return Err(fail("4.2.1", "has a target with a field missing").into());
            }
            unique(&qualified).then_some(()).ok_or_else(|| fail("4.2.2", "is not unique").into())
        }
        IdentityCategory::KeyRef => {
            let Some(key) = constraint.refer else { return Ok(()) };
            let table = node_table(schema, (tree, decls), (element, key), found)?;
            let Some(table) = table else { return Err(fail("4.3", "refers to a key not in scope").into()) };
            let all_keyed = qualified.iter().all(|(_, k)| keyed(k).is_some_and(|sought| table.get(&sought).is_some_and(Option::is_some)));
            all_keyed.then_some(()).ok_or_else(|| fail("4.3", "refers to a key-sequence its key does not have").into())
        }
    }
}

/// Whether no two of `qualified` have equal key-sequences, so each one's
/// key is not among those before it.
fn unique(qualified: &[(NodeId, KeySequence)]) -> bool {
    let mut seen = HashSet::new();
    qualified.iter().filter_map(|(_, k)| keyed(k)).all(|key| seen.insert(key))
}

/// [Schema1 §3.11.5] The node table of key or unique `key` at `element`.
/// It holds the qualified nodes of it at `element` and at each element
/// below declared with it, found in `decls` as they are in document
/// order, up to the node following `element`'s subtree. Each one's are
/// kept in `found`. A key-sequence of two nodes is marked conflicting.
/// The table is none if no such element is.
fn node_table(
    schema: &Schema,
    (tree, decls): (&Tree, &[(NodeId, ElementId)]),
    (element, key): (NodeId, ConstraintId),
    found: &mut Found,
) -> Step<Option<Table>> {
    let Some(definition) = schema.constraint(key) else { return Ok(None) };
    let after = tree.following(element);
    let below = decls.get(decls.partition_point(|(e, _)| *e < element)..decls.partition_point(|(e, _)| after.is_none_or(|a| *e < a)));
    let mut table: Option<Table> = None;
    for &(e, d) in below.unwrap_or_default() {
        if schema.element(d).is_none_or(|d| !d.constraints.contains(&key)) {
            continue;
        }
        let qualified = match found.entry((e, key)) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(slot) => {
                let (_, qualified) = node_sets(schema, (tree, decls), e, definition)?;
                slot.insert(qualified.iter().filter_map(|(node, k)| Some((*node, keyed(k)?))).collect())
            }
        };
        let entries = table.get_or_insert_with(HashMap::new);
        for (node, k) in &*qualified {
            let entry = entries.entry(k.clone()).or_insert(Some(*node));
            if *entry != Some(*node) {
                *entry = None;
            }
        }
    }
    Ok(table)
}

/// The target node set's size, and the qualified node set with each
/// one's key-sequence, of `constraint` at `element` [Schema1 §3.11.4
/// clauses 1 to 4].
fn node_sets(
    schema: &Schema,
    (tree, decls): (&Tree, &[(NodeId, ElementId)]),
    element: NodeId,
    constraint: &IdentityConstraint,
) -> Step<(usize, Vec<(NodeId, KeySequence)>)> {
    let targets = select(tree, element, &constraint.selector);
    if targets.contains(&element) {
        let why = "selects the element itself, not one below it";
        return Err(Failure::new("[Schema1 §3.11.4 cvc-identity-constraint.2]", format!("{} {why}", constraint.name.text())).into());
    }
    let mut qualified = Vec::new();
    for &target in &targets {
        if let Some(k) = key_sequence(schema, (tree, decls), target, constraint)? {
            qualified.push((target, k));
        }
    }
    Ok((targets.len(), qualified))
}

/// The key-sequence of `target`, each field's one node's typed value. It
/// is none if a field selects no node.
fn key_sequence(
    schema: &Schema,
    (tree, decls): (&Tree, &[(NodeId, ElementId)]),
    target: NodeId,
    constraint: &IdentityConstraint,
) -> Step<Option<KeySequence>> {
    let fail = |clause: &str, why: &str| {
        Failure::new(&format!("[Schema1 §3.11.4 cvc-identity-constraint.{clause}]"), format!("{} {why}", constraint.name.text()))
    };
    let mut out = Vec::new();
    for field in &constraint.fields {
        let nodes = select(tree, target, field);
        let node = match nodes.as_slice() {
            [] => return Ok(None),
            [one] => *one,
            _ => return Err(fail("3", "has a field selecting more than one node").into()),
        };
        let simple = tree.kind(node) == Some(Kind::Attribute)
            || tree
                .annotation(node)
                .is_some_and(|a| matches!(a.typing, Typing::Atomic(_) | Typing::List(_) | Typing::Items(_) | Typing::AnySimple));
        if !simple {
            return Err(fail("3", "has a field selecting a node of no simple type").into());
        }
        let nillable = decls
            .binary_search_by_key(&node, |(n, _)| *n)
            .ok()
            .and_then(|i| decls.get(i))
            .and_then(|(_, d)| schema.element(*d))
            .is_some_and(|d| d.nillable);
        if nillable && constraint.category == IdentityCategory::Key {
            return Err(fail("4.2.3", "has a field validated by a nillable declaration").into());
        }
        out.push(tree.typed_value(node)?);
    }
    Ok(Some(out))
}

/// The nodes `paths` select from `context`, in document order, each once.
fn select(tree: &Tree, context: NodeId, paths: &[Path]) -> Vec<NodeId> {
    let mut out = Vec::new();
    for path in paths {
        let mut at: Vec<NodeId> = if path.descendants {
            std::iter::once(context).chain(tree.descendants(context).filter(|&d| tree.kind(d) == Some(Kind::Element))).collect()
        } else {
            vec![context]
        };
        for step in &path.steps {
            at = match step {
                PathStep::Itself => at,
                PathStep::Child(test) => at
                    .iter()
                    .flat_map(|&e| tree.children(e))
                    .filter(|&c| {
                        tree.kind(c) == Some(Kind::Element) && tree.name(c).is_some_and(|n| test.matches(n.uri.as_deref(), &n.local))
                    })
                    .collect(),
            };
        }
        if let Some(test) = &path.attribute {
            at = at
                .iter()
                .flat_map(|&e| tree.attributes(e))
                .filter(|&a| tree.name(a).is_some_and(|n| test.matches(n.uri.as_deref(), &n.local)))
                .collect();
        }
        out.extend(at);
    }
    out.sort_unstable();
    out.dedup();
    out
}
