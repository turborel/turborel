//! XML values, which are XQuery sequences [ISO/IEC 9075-14:2006 draft
//! §4.2.3]. Each item is a node of a tree or an atomic value [XQueryDM
//! §2.5].
//!
//! \[DESIGN\] A node is its tree, shared, and its place in it (RULES.md
//! D106). So the nodes of one tree in many values are the same nodes, and
//! their identity holds [XQueryDM §2.3]. A copy makes a tree of its own
//! (§10.18).

use std::sync::Arc;

use super::tree::{Kind, NodeId, QName, Tree};
use crate::error::Result;

/// A node of a tree [XQueryDM §6].
#[derive(Debug, Clone)]
pub struct Node {
    tree: Arc<Tree>,
    id: NodeId,
}

impl Node {
    /// The node `id` of `tree`.
    #[must_use]
    pub fn new(tree: Arc<Tree>, id: NodeId) -> Node {
        Node { tree, id }
    }

    /// The root of `tree`, which is the document node of a tree a parse
    /// makes.
    #[must_use]
    pub fn root(tree: Tree) -> Node {
        Node { tree: Arc::new(tree), id: NodeId::ROOT }
    }

    /// Its tree.
    #[must_use]
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// Its place in its tree.
    #[must_use]
    pub fn id(&self) -> NodeId {
        self.id
    }

    /// Its kind, none if its tree has no node of its place.
    #[must_use]
    pub fn kind(&self) -> Option<Kind> {
        self.tree.kind(self.id)
    }

    /// Whether `self` and `other` are the same node [XQueryDM §2.3]
    /// [ISO/IEC 9075-14:2006 draft §10.6 GR1c].
    #[must_use]
    pub fn is(&self, other: &Node) -> bool {
        Arc::ptr_eq(&self.tree, &other.tree) && self.id == other.id
    }

    /// The node `id` of its tree, sharing it.
    #[must_use]
    pub fn at(&self, id: NodeId) -> Node {
        Node { tree: Arc::clone(&self.tree), id }
    }

    /// Where `self` is in document order beside `other` [XQueryDM §2.4].
    /// Nodes of one tree are ordered by their places in it, and nodes of
    /// two by where their trees are held. \[DESIGN\] The order of trees is
    /// implementation-dependent, but stable and with all of a tree's nodes
    /// together [XQuery §2.4.1] (RULES.md D106). That holds because a tree
    /// stays at one address while a node of it lives, and every node holds
    /// its tree.
    #[must_use]
    pub fn document_order(&self, other: &Node) -> std::cmp::Ordering {
        if Arc::ptr_eq(&self.tree, &other.tree) {
            return self.id.cmp(&other.id);
        }
        Arc::as_ptr(&self.tree).addr().cmp(&Arc::as_ptr(&other.tree).addr())
    }

    /// Its typed value [XQueryDM §5.15]. An element or attribute a
    /// validation typed has what its type annotation reads from its string
    /// value (`Tree::typed_value`). One no schema typed has its string
    /// value, untyped [§6.2.3, §6.3.3]. A comment or processing instruction
    /// has its content, a string [§6.5, §6.6]. A document or text node has
    /// its string value, untyped [§6.1, §6.7].
    ///
    /// # Errors
    ///
    /// SQLSTATE 10000 of an element of element-only content, which has no
    /// typed value [XQueryFO §2.4 err:FOTY0012], or of a string value its
    /// type annotation does not read, err:FORG0001.
    pub fn typed_value(&self) -> Result<Vec<Atomic>> {
        let kind = match self.kind() {
            Some(Kind::Element | Kind::Attribute) => return self.tree.typed_value(self.id),
            Some(Kind::Comment | Kind::ProcessingInstruction) => AtomicType::String,
            Some(Kind::Document | Kind::Text) | None => AtomicType::UntypedAtomic,
        };
        Ok(vec![Atomic::new(kind, self.tree.string_value(self.id))])
    }
}

/// The type of an atomic value [XQueryDM §2.6.2]. It is an atomic built-in
/// datatype of XML Schema [Schema2 §3.2, §3.3], or one of the three XQuery adds,
/// `xdt:untypedAtomic` and the two durations (`xml/atomic/types.rs`). A
/// value of a type an XML Schema derives from one is of the built-in type
/// it is derived from, with the facets checked (`xml/schema.rs`), and
/// annotated with its own type's name (`Atomic::annotation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AtomicType {
    /// `xs:string`.
    String,
    /// `xdt:untypedAtomic`, the type of the value of an attribute or
    /// element no schema types [XQueryDM §6.2.3, §6.3.3].
    UntypedAtomic,
    /// `xs:boolean` [Schema2 §3.2.2].
    Boolean,
    /// `xs:decimal` [Schema2 §3.2.3].
    Decimal,
    /// `xs:integer` [Schema2 §3.3.13].
    Integer,
    /// `xs:float` [Schema2 §3.2.4].
    Float,
    /// `xs:double` [Schema2 §3.2.5].
    Double,
    /// `xs:date` [Schema2 §3.2.9].
    Date,
    /// `xs:time` [Schema2 §3.2.8].
    Time,
    /// `xs:dateTime` [Schema2 §3.2.7].
    DateTime,
    /// `xdt:yearMonthDuration` [XQueryFO §10.3.1].
    YearMonthDuration,
    /// `xdt:dayTimeDuration` [XQueryFO §10.3.2].
    DayTimeDuration,
    /// `xs:hexBinary` [Schema2 §3.2.15].
    HexBinary,
    /// `xs:duration` [Schema2 §3.2.6].
    Duration,
    /// `xs:gYearMonth` [Schema2 §3.2.10].
    GYearMonth,
    /// `xs:gYear` [Schema2 §3.2.11].
    GYear,
    /// `xs:gMonthDay` [Schema2 §3.2.12].
    GMonthDay,
    /// `xs:gDay` [Schema2 §3.2.13].
    GDay,
    /// `xs:gMonth` [Schema2 §3.2.14].
    GMonth,
    /// `xs:base64Binary` [Schema2 §3.2.16].
    Base64Binary,
    /// `xs:anyURI` [Schema2 §3.2.17].
    AnyUri,
    /// `xs:QName` [Schema2 §3.2.18].
    QName,
    /// `xs:NOTATION` [Schema2 §3.2.19].
    Notation,
    /// `xs:normalizedString` [Schema2 §3.3.1].
    NormalizedString,
    /// `xs:token` [Schema2 §3.3.2].
    Token,
    /// `xs:language` [Schema2 §3.3.3].
    Language,
    /// `xs:NMTOKEN` [Schema2 §3.3.4].
    NmToken,
    /// `xs:Name` [Schema2 §3.3.6].
    Name,
    /// `xs:NCName` [Schema2 §3.3.7].
    NcName,
    /// `xs:ID` [Schema2 §3.3.8].
    Id,
    /// `xs:IDREF` [Schema2 §3.3.9].
    IdRef,
    /// `xs:ENTITY` [Schema2 §3.3.11].
    Entity,
    /// `xs:nonPositiveInteger` [Schema2 §3.3.14].
    NonPositiveInteger,
    /// `xs:negativeInteger` [Schema2 §3.3.15].
    NegativeInteger,
    /// `xs:long` [Schema2 §3.3.16].
    Long,
    /// `xs:int` [Schema2 §3.3.17].
    Int,
    /// `xs:short` [Schema2 §3.3.18].
    Short,
    /// `xs:byte` [Schema2 §3.3.19].
    Byte,
    /// `xs:nonNegativeInteger` [Schema2 §3.3.20].
    NonNegativeInteger,
    /// `xs:unsignedLong` [Schema2 §3.3.21].
    UnsignedLong,
    /// `xs:unsignedInt` [Schema2 §3.3.22].
    UnsignedInt,
    /// `xs:unsignedShort` [Schema2 §3.3.23].
    UnsignedShort,
    /// `xs:unsignedByte` [Schema2 §3.3.24].
    UnsignedByte,
    /// `xs:positiveInteger` [Schema2 §3.3.25].
    PositiveInteger,
}

/// An atomic value [XQueryDM §2.6.4], as its type and its canonical
/// lexical form, which casting it to `xs:string` gives [XQueryFO §17.1.2].
///
/// \[DESIGN\] A value of a user-defined atomic type, one an XML Schema
/// derives by restriction [XQueryDM §2.6.1], is held as a value of the
/// built-in type it restricts (RULES.md D106). Its value space is a subset
/// of that type's [Schema2 §2.5.2.1]. It carries the name of its own type
/// as its type annotation. So it is compared, cast and computed as a value
/// of the built-in type, and matched by its own type's derivation [XQuery
/// §2.5.4.2].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Atomic {
    /// Its type, the built-in type it is of or its user-defined type
    /// restricts.
    pub kind: AtomicType,
    /// Its canonical lexical form.
    pub lexical: Box<str>,
    /// The namespace URI of a qualified name, an `xs:QName` or
    /// `xs:NOTATION` whose value is a local name, a prefix and a namespace
    /// URI [XQueryDM §3.3.3], its lexical form the prefix and local name
    /// alone; none of a name in no namespace, and of every other value.
    pub namespace: Option<Box<str>>,
    /// The name of its user-defined atomic type, an anonymous one's the
    /// validation made [XQueryDM §2.6.1, §3.3.1.2]; none of a value of a
    /// built-in type.
    pub annotation: Option<Arc<QName>>,
}

impl Atomic {
    /// The value of `kind` whose canonical lexical form is `lexical`, of
    /// no namespace and no user-defined type.
    #[must_use]
    pub fn new(kind: AtomicType, lexical: impl Into<Box<str>>) -> Atomic {
        Atomic { kind, lexical: lexical.into(), namespace: None, annotation: None }
    }

    /// The `xs:QName` of the namespace URI `uri`, none or empty for no
    /// namespace, written `lexical`, a prefix perhaps and a local name
    /// [XQueryDM §3.3.3].
    #[must_use]
    pub fn qname(uri: Option<&str>, lexical: &str) -> Atomic {
        let namespace = uri.filter(|u| !u.is_empty()).map(Into::into);
        Atomic { kind: AtomicType::QName, lexical: lexical.into(), namespace, annotation: None }
    }

    /// It of the user-defined atomic type named `annotation`, or of its
    /// built-in type alone if none.
    #[must_use]
    pub fn annotated(self, annotation: Option<Arc<QName>>) -> Atomic {
        Atomic { annotation, ..self }
    }
}

/// An item of a sequence [XQueryDM §2.5].
#[derive(Debug, Clone)]
pub enum Item {
    /// A node.
    Node(Node),
    /// An atomic value.
    Atomic(Atomic),
}

/// An XQuery sequence, the value of an XML value that is not null
/// [ISO/IEC 9075-14:2006 draft §4.2.3].
#[derive(Debug, Clone)]
pub struct Sequence {
    items: Vec<Item>,
}

impl Default for Sequence {
    /// The empty sequence, as `Sequence::empty` makes it.
    fn default() -> Sequence {
        Sequence::empty()
    }
}

impl Sequence {
    /// The sequence of `items`, in order.
    #[must_use]
    pub fn new(items: Vec<Item>) -> Sequence {
        Sequence { items }
    }

    /// The empty sequence. It is `Default`'s value too, made here as a
    /// `const fn` for constants of it.
    #[must_use]
    pub const fn empty() -> Sequence {
        Sequence { items: Vec::new() }
    }

    /// The sequence of the one document node of `tree`, what a parse
    /// makes [§10.16 GR10].
    #[must_use]
    pub fn document(tree: Tree) -> Sequence {
        Sequence { items: vec![Item::Node(Node::root(tree))] }
    }

    /// \[DESIGN\] About how many octets it holds. A node counts its whole
    /// tree, so a tree that many items share is counted by each and the sum
    /// is never too low. An atomic value counts its lexical form.
    #[must_use]
    pub fn held_bytes(&self) -> usize {
        self.items
            .iter()
            .map(|item| match item {
                Item::Node(node) => node.tree().held_bytes(),
                Item::Atomic(atomic) => atomic.lexical.len(),
            })
            .fold(0, usize::saturating_add)
    }

    /// Its items, in order.
    #[must_use]
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Its items, in order, taken.
    #[must_use]
    pub fn into_items(self) -> Vec<Item> {
        self.items
    }

    /// The document node it is alone, if it is one.
    fn only_document(&self) -> Option<&Node> {
        match self.items.as_slice() {
            [Item::Node(node)] => Some(node).filter(|n| n.kind() == Some(Kind::Document)),
            _ => None,
        }
    }

    /// Whether it is one document node [§4.2.3], what a site of an
    /// XML(CONTENT) type holds [§10.2 GR1a ii].
    #[must_use]
    pub fn is_content(&self) -> bool {
        self.only_document().is_some()
    }

    /// Whether it is one document node whose children are one element and
    /// comments and processing instructions [§4.2.3], what a site of an
    /// XML(DOCUMENT) type holds [§10.2 GR1a i].
    #[must_use]
    pub fn is_document(&self) -> bool {
        self.only_document().is_some_and(|d| {
            let tree = d.tree();
            // One pass over the children, counting the elements, none of
            // them of another kind.
            let elements = tree.children(d.id()).try_fold(0_usize, |elements, c| match tree.kind(c) {
                Some(Kind::Element) => elements.checked_add(1),
                Some(Kind::Comment | Kind::ProcessingInstruction) => Some(elements),
                Some(Kind::Document | Kind::Attribute | Kind::Text) | None => None,
            });
            elements == Some(1)
        })
    }
}

#[cfg(test)]
mod tests;
