//! [ISO/IEC 9075-2:2023 §7.6 SR8] A `<collection derived table>`, and the
//! JSON tables and GRAPH_TABLEs planned as one, laterally over the rows of
//! its input.

use std::sync::Arc;

use super::{AggCall, Cond, Expr, GraphMatch};

/// [ISO/IEC 9075-2:2023 §7.6 SR8] A `<collection derived table>` over the
/// rows of `input`, of plans `P`. Each row of it is a row of `input`, then
/// one column for each element, or one for each field of an element of
/// row type, then the ordinal if WITH ORDINALITY is written.
#[derive(Debug, Clone)]
pub struct Unnest<P> {
    /// The `<collection value expression>`s, over the columns of `input`.
    pub collections: Vec<Expr>,
    /// Of each collection, the degree of its element type if it is a row
    /// type, whose fields are columns of their own [SR8m ii, SR8n].
    pub spread: Vec<Option<usize>>,
    /// WITH ORDINALITY, so the ordinal is a column after the elements.
    pub ordinality: bool,
    /// [ISO/IEC 9075-2:2023 §7.10 GR1d] Of the second operand of a LEFT
    /// join, its `<join condition>`, over the columns of its rows. A row of
    /// `input` that none of them makes true is kept, its own columns null.
    pub outer: Option<Cond>,
    /// Its own columns' display names, after `input`'s.
    pub names: Vec<String>,
    /// The rows each gives the rows of its collections.
    pub input: P,
    /// [ISO/IEC 9075-2:2023 §7.11] Of a `<JSON table>`, which is planned
    /// as a collection derived table is, laterally, the table. Its operands
    /// are `collections` (`JsonTable::open`), its columns are its own, and
    /// `spread` and `ordinality` are none.
    pub json: Option<Arc<crate::json::JsonTable>>,
    /// \[EXTENSION\] Of a GRAPH_TABLE, which is planned as a lateral
    /// derived table is, the bound table. Its operands are `collections`,
    /// and its columns are its COLUMNS (`logical/graph.rs`).
    pub graph: Option<Arc<GraphMatch>>,
    /// \[DESIGN\] (RULES.md D1605) Of a lateral derived table whose
    /// query is planned once with each outer reference a slot, that plan,
    /// which a part's threads and members run for each row
    /// (`exec/unnest/lateral.rs`). None of any other, and of every logical
    /// plan's.
    pub lateral: Option<Arc<Lateral>>,
}

/// \[DESIGN\] (RULES.md D1605) A lateral derived table's query planned
/// once, each outer reference a slot whose value its row gives. Its rows
/// make the collection its query's subquery makes, the multiset of the
/// ROWs of their first `width` columns [ISO/IEC 9075-2:2023 §6.52 GR3].
#[derive(Debug)]
pub struct Lateral {
    /// The query's plan, its slot `n` the value of `slots[n]`.
    pub inner: crate::physical::Plan,
    /// The expressions, over the input's rows, whose values the slots take.
    pub slots: Vec<Expr>,
    /// The columns of each of its rows the collection takes.
    pub width: usize,
    /// The set function its subquery gathers them by, whose overflow it
    /// raises as the subquery would. None on a member, which declines a
    /// row whose rows pass the most a multiset holds.
    pub gathered: Option<AggCall>,
    /// What a run costs, in rows read, as the inner plan was priced.
    pub cost: f64,
    /// The rows a run gives, as estimated.
    pub rows: f64,
    /// Whether a slot is placed in an index's probe or a nearest read's
    /// measure. A row whose slot values hold a null then runs the query as
    /// the serial plan runs it, as a null placed there says nothing of the
    /// rows the query finds. Of any other, a null slot is evaluated as the
    /// null the outer reference is.
    pub keyed: bool,
}

impl<P> Unnest<P> {
    /// It apart from its input, and its input.
    pub fn split(self) -> (Unnest<()>, P) {
        let Unnest { collections, spread, ordinality, outer, names, input, json, graph, lateral } = self;
        (Unnest { collections, spread, ordinality, outer, names, input: (), json, graph, lateral }, input)
    }

    /// It over `f` of its input, the rest copied.
    pub fn with_input<Q>(&self, f: impl FnOnce(&P) -> Q) -> Unnest<Q> {
        Unnest {
            collections: self.collections.clone(),
            spread: self.spread.clone(),
            ordinality: self.ordinality,
            outer: self.outer.clone(),
            names: self.names.clone(),
            input: f(&self.input),
            json: self.json.clone(),
            graph: self.graph.clone(),
            lateral: self.lateral.clone(),
        }
    }

    /// The number of its own columns, those of the elements and the
    /// ordinal's.
    pub fn width(&self) -> usize {
        let elements = self.spread.iter().map(|s| s.unwrap_or(1)).sum::<usize>();
        let json = self.json.as_ref().map_or(0, |j| j.width);
        let graph = self.graph.as_ref().map_or(0, |g| g.columns.len());
        elements.saturating_add(usize::from(self.ordinality)).saturating_add(json).saturating_add(graph)
    }
}

impl Unnest<()> {
    /// The same collection derived table over `input`.
    pub fn over<Q>(self, input: Q) -> Unnest<Q> {
        let Unnest { collections, spread, ordinality, outer, names, input: (), json, graph, lateral } = self;
        Unnest { collections, spread, ordinality, outer, names, input, json, graph, lateral }
    }
}
