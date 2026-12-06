//! How each row a statement writes gets the values of its table's identity
//! column and generated columns [ISO/IEC 9075-2:2023 §15.11 GR3a, GR6a;
//! §15.14 GR7a, GR9; §11.11 GR2], and each row an INSERT inserts the value
//! of its system-generated or derived self-referencing column [§14.11
//! GR7d, GR7e]; and the rules an INSERT keeps for them [§14.11 SR12,
//! SR13].

use std::sync::Arc;

use crate::ast::{InsertSource, Overriding, QueryExpression, RowElement, ValuesRow};
use crate::binder::written_generations;
use crate::catalog::{Generated, SequenceDesc, TableDesc};
use crate::db::State;
use crate::db::rule;
use crate::error::{Result, SqlError, SqlState};
use crate::exec::{Subqueries, eval};
use crate::logical::Expr;
use crate::storage::Row;
use crate::value::{DataType, assign};

/// What a statement gives each row it writes of a table. That is its
/// identity column's next value, if it is unassigned in each, the value of
/// its self-referencing column, if an INSERT generates it, and each
/// generated column's value.
#[derive(Debug, Clone, Default)]
pub(in crate::db) struct Generating {
    /// The identity column, its position, type and sequence generator, if
    /// each row takes the generator's next value \[§15.11 GR3a\].
    draw: Option<(usize, DataType, Arc<SequenceDesc>)>,
    /// The self-referencing column, its position and how its value is
    /// made, if each row inserted is given it \[§14.11 GR7d\].
    reference: Option<(usize, Referencing)>,
    /// Each generated column, its position, type and generation expression
    /// bound over the row \[§15.11 GR6a\].
    exprs: Vec<(usize, DataType, Expr)>,
    /// \[EXTENSION\] (§4.2) Of a node or edge table, what its
    /// pseudo-columns are given.
    native: Option<crate::db::graphs::native::Native>,
}

/// [ISO/IEC 9075-2:2023 §14.11 GR7d] How the value of a self-referencing
/// column is made.
#[derive(Debug, Clone)]
enum Referencing {
    /// [GR7d i] The REF value of the candidate row, the next value of the
    /// sequence generator its subtable family shares.
    System(Arc<SequenceDesc>),
    /// [GR7d ii] Derived from the columns at these positions, those of the
    /// derivational attributes.
    Derived(Vec<usize>),
}

/// What a statement draws for each row it writes. It says whether its
/// identity column takes its generator's next value, unassigned in every
/// row. It says whether its system-generated or derived self-referencing
/// column is given its value. Only an INSERT's rows are, but those that
/// OVERRIDING SYSTEM VALUE gives one [ISO/IEC 9075-2:2023 §14.11 GR7d, GR7e
/// ii].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::db) struct Drawing {
    /// The identity column's next value.
    identity: bool,
    /// The self-referencing column's value.
    reference: bool,
    /// Whether the statement inserts rows into the table, which is then
    /// insertable-into [§14.11 SR5].
    inserting: bool,
    /// \[EXTENSION\] Whether a row inserted into a node or edge table keeps
    /// the identity OVERRIDING SYSTEM VALUE gives it (RULES.md D4179).
    identified: bool,
}

impl From<bool> for Drawing {
    /// Of a statement that inserts no row. It draws `identity`, and no
    /// self-referencing column's value, which no update changes [§14.15
    /// SR3].
    fn from(identity: bool) -> Drawing {
        Drawing { identity, reference: false, inserting: false, identified: false }
    }
}

impl Generating {
    /// Of table `desc`, its generated columns. If `draw` says, it gives its
    /// identity column's next value, the column unassigned in every row,
    /// and its self-referencing column's value.
    ///
    /// # Errors
    ///
    /// A generation expression binds no more; SQLCODE -103 if an INSERT's
    /// table is no insertable-into table [§14.11 SR5]; -910 if a
    /// derivational attribute is no column of `desc`.
    pub(in crate::db) fn of(st: &State, desc: &TableDesc, draw: impl Into<Drawing>) -> Result<Generating> {
        let draw = draw.into();
        if draw.inserting {
            crate::db::typed::insertable_into(st, desc)?;
        }
        let typed = |at: usize| desc.columns.get(at).map(|c| c.data_type.clone());
        // A column computed after commit is null in a row inserted, and
        // kept otherwise.
        let written = if draw.inserting { None } else { Some(&[][..]) };
        let exprs = written_generations(st, desc, written)?.into_iter().filter_map(|(at, e)| Some((at, typed(at)?, e))).collect();
        let identity =
            desc.columns.iter().enumerate().find_map(|(at, c)| Some((at, c.data_type.clone(), Arc::new(c.identity()?.sequence.clone()))));
        let reference = if draw.reference { referencing(desc)? } else { None };
        let native = crate::db::graphs::native::Native::of(desc, (draw.inserting, draw.identified));
        Ok(Generating { draw: identity.filter(|_| draw.identity), reference, exprs, native })
    }

    /// [ISO/IEC 9075-2:2023 §11.11 GR2] Of the column at `at` of `desc`
    /// alone, a column added. An identity column takes its next value, a
    /// generated column its generation expression's, and another nothing.
    ///
    /// # Errors
    ///
    /// As `of`.
    pub(in crate::db) fn of_column(st: &State, desc: &TableDesc, at: usize) -> Result<Generating> {
        let all = Generating::of(st, desc, true)?;
        Ok(Generating {
            draw: all.draw.filter(|(k, ..)| *k == at),
            reference: None,
            exprs: all.exprs.into_iter().filter(|(k, ..)| *k == at).collect(),
            native: None,
        })
    }

    /// The positions of the columns it gives each row values of.
    pub(in crate::db) fn columns(&self) -> impl Iterator<Item = usize> + '_ {
        let reference =
            self.reference.iter().map(|(at, _)| *at).chain(self.native.as_ref().and_then(crate::db::graphs::native::Native::drawn));
        self.draw.iter().map(|(at, ..)| *at).chain(reference).chain(self.exprs.iter().map(|(at, ..)| *at))
    }

    /// \[EXTENSION\] (§4.2) The position of the identity it draws for each
    /// row inserted into a node or edge table, if it draws one.
    pub(in crate::db) fn drawn_identity(&self) -> Option<usize> {
        self.native.as_ref().and_then(crate::db::graphs::native::Native::drawn)
    }

    /// \[DESIGN\] The position of the identity column it gives each row
    /// the next value of, if it gives one (RULES.md D198).
    pub(in crate::db) fn identity_column(&self) -> Option<usize> {
        self.draw.as_ref().map(|(at, ..)| *at)
    }

    /// Whether it gives each row its identity column's next value.
    pub(in crate::db) fn draws(&self) -> bool {
        self.draw.is_some()
    }

    /// `row` given its self-referencing column's value, if it is given
    /// one, and its identity column's next value, if each row takes it,
    /// then each generated column's value, by store assignment [§9.2]. A
    /// generation expression has no subqueries, so `subqueries` runs none.
    ///
    /// # Errors
    ///
    /// SQLSTATE 2200H if the identity column's generator, or the
    /// self-referencing column's, is exhausted; an exception a generation
    /// expression raises, or its value's assignment; SQLCODE -900 if a
    /// derived reference is too long.
    pub(in crate::db) fn give(&self, st: &State, row: &mut Row, subqueries: &dyn Subqueries) -> Result<()> {
        if let Some(native) = &self.native {
            native.give(st, row)?;
        }
        if let Some((at, how)) = &self.reference {
            let value = match how {
                Referencing::System(seq) => crate::db::typed::system_reference(&st.next_value(seq)?)?,
                Referencing::Derived(columns) => crate::db::typed::derived_reference(row, columns)?,
            };
            put(row, *at, value)?;
        }
        if let Some((at, t, seq)) = &self.draw {
            let next = st.next_value(seq).map_err(|e| of_identity(e, seq))?;
            put(row, *at, assign(next, t, "ISO/IEC 9075-2:2023 §15.11 GR3a iii")?)?;
        }
        for (at, t, e) in &self.exprs {
            let value = eval(e, row, subqueries)?;
            put(row, *at, assign(value, t, "ISO/IEC 9075-2:2023 §15.11 GR6a, §15.14 GR9")?)?;
        }
        Ok(())
    }
}

/// [ISO/IEC 9075-2:2023 §14.11 GR7d] How the system-generated or derived
/// self-referencing column of `desc` is given its values, and its
/// position, if it has one.
///
/// # Errors
///
/// SQLCODE -910 if a derivational attribute is no column of `desc`.
fn referencing(desc: &TableDesc) -> Result<Option<(usize, Referencing)>> {
    for (at, c) in desc.columns.iter().enumerate() {
        match &c.generated {
            Some(Generated::SystemReference(seq)) => return Ok(Some((at, Referencing::System(Arc::new(seq.clone()))))),
            Some(Generated::DerivedReference(names)) => {
                let position = |n: &String| {
                    let found = desc.columns.iter().position(|d| d.name == *n);
                    found.ok_or_else(|| crate::db::api(format!("[DESIGN] {} has no derivational attribute {n}", desc.name)))
                };
                return Ok(Some((at, Referencing::Derived(names.iter().map(position).collect::<Result<_>>()?))));
            }
            Some(Generated::Identity(_) | Generated::Expression(_) | Generated::SystemTime { .. } | Generated::Graph(_)) | None => {}
        }
    }
    Ok(None)
}

/// `value` in the column at `at` of `row`.
///
/// # Errors
///
/// SQLCODE -910 if `row` has no column `at`.
pub(in crate::db) fn put(row: &mut Row, at: usize, value: crate::value::Value) -> Result<()> {
    let slot = row.get_mut(at).ok_or_else(|| crate::db::api(format!("[DESIGN] a row has no column {at}")))?;
    *slot = value;
    Ok(())
}

/// `e`, raised drawing from the generator `seq` of an identity column. It
/// is said to be of the identity column of its table, whose name it has.
fn of_identity(e: SqlError, seq: &SequenceDesc) -> SqlError {
    if e.state != Some(SqlState::SEQUENCE_GENERATOR_LIMIT_EXCEEDED) {
        return e;
    }
    let msg = format!(
        "[ISO/IEC 9075-2:2023 §9.35 GR3a] the sequence generator of the identity column of {} has issued every value of its cycle, and is of NO CYCLE",
        seq.name
    );
    SqlError { msg, ..e }
}

/// Whether an object column of an INSERT is given values, and where the
/// first is written, if the INSERT says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Given {
    /// By DEFAULT VALUES, or DEFAULT in every row of its VALUES
    /// [ISO/IEC 9075-2:2023 §14.11 SR11b], so it is defaulted.
    Defaulted,
    /// By a query expression other than VALUES.
    Queried,
    /// In a row of its VALUES, written there.
    At(usize),
}

impl Given {
    /// Where a refusal of a value given points, if anywhere.
    fn at(self) -> Option<usize> {
        match self {
            Given::At(at) => Some(at),
            Given::Defaulted | Given::Queried => None,
        }
    }
}

/// Where the values an INSERT gives come from. That is an `<insert columns
/// and source>` [ISO/IEC 9075-2:2023 §14.11], or the one row of a MERGE's
/// `<merge insert value list>` [§14.12].
#[derive(Debug, Clone, Copy)]
pub(in crate::db) enum Inserted<'a> {
    /// An INSERT's source.
    Source(&'a InsertSource),
    /// A MERGE's row of values.
    Row(&'a ValuesRow),
}

impl Inserted<'_> {
    /// The rule giving a generated column only DEFAULT. It is §14.11 SR12
    /// of an INSERT, and §14.12 SR18f of a MERGE.
    fn generated_rule(self) -> &'static str {
        match self {
            Inserted::Source(_) => "§14.11 SR12",
            Inserted::Row(_) => "§14.12 SR18f",
        }
    }

    /// The rules of the `<override clause>`, in order. They are when it is
    /// written at all, of an identity column always generated, of one
    /// generated by default, and of a system-generated or derived
    /// self-referencing column. They are §14.11 SR13 of an INSERT, and
    /// §14.12 SR18h of a MERGE.
    fn override_rules(self) -> [&'static str; 4] {
        match self {
            Inserted::Source(_) => ["§14.11 SR13", "§14.11 SR13b", "§14.11 SR13c", "§14.11 SR13a"],
            Inserted::Row(_) => ["§14.12 SR18h", "§14.12 SR18h ii", "§14.12 SR18h iii", "§14.12 SR18h i"],
        }
    }

    /// The rule of the `<override clause>` of a system-time period start
    /// or end column. It is §14.11 SR13d of an INSERT, and §14.12 SR18h iv
    /// of a MERGE.
    fn system_time_rule(self) -> &'static str {
        match self {
            Inserted::Source(_) => "§14.11 SR13d",
            Inserted::Row(_) => "§14.12 SR18h iv",
        }
    }
}

/// [ISO/IEC 9075-2:2023 §14.11 SR11b, §14.12 SR18b] Whether the object
/// column `k` of an INSERT from `source` is given values, and where.
fn given_at(source: Inserted<'_>, k: usize) -> Given {
    let at = |r: &ValuesRow| match r.elements.get(k) {
        Some(RowElement::Default(_)) => None,
        Some(RowElement::Value(_, at) | RowElement::Null(at)) => Some(Given::At(*at)),
        None => Some(Given::At(r.at)),
    };
    let query = match source {
        Inserted::Row(row) => return at(row).unwrap_or(Given::Defaulted),
        Inserted::Source(InsertSource::DefaultValues) => return Given::Defaulted,
        Inserted::Source(InsertSource::Query(query)) => &**query,
    };
    let QueryExpression::Values(rows) = query else { return Given::Queried };
    rows.iter().find_map(at).unwrap_or(Given::Defaulted)
}

/// Error `e`, placed `at` if that says where.
fn placed(e: SqlError, at: Option<usize>) -> SqlError {
    match at {
        Some(at) => e.or_at(at),
        None => e,
    }
}

/// [ISO/IEC 9075-2:2023 §14.11 SR12, SR13, §14.12 SR18f, SR18h] Checks an
/// INSERT, or a MERGE's, into base table `desc`, its object columns
/// `object` by their positions, from `source`, with the `<override clause>`
/// `overriding`. It gives no generated column a value. It gives an
/// identity column one as its override says. It gives a system-generated
/// or derived self-referencing column one only with an `<override clause>`
/// \[SR13a\]. It gives a system-time period column one only with
/// OVERRIDING USER VALUE, which ignores it \[SR13d\].
///
/// It gives what each row draws. The identity column, if the table has
/// one, draws its generator's next value if it is no object column, or its
/// values are given by DEFAULT VALUES, or OVERRIDING USER VALUE ignores
/// them \[GR7e\]. The self-referencing column draws its generated value
/// unless it is an object column and OVERRIDING SYSTEM VALUE keeps the
/// value given \[GR7d, GR7e ii\].
///
/// # Errors
///
/// SQLCODE -103 for a rule the INSERT breaks.
pub(in crate::db) fn check_override(
    desc: &TableDesc,
    object: &[usize],
    (source, overriding): (Inserted<'_>, Option<Overriding>),
) -> Result<Drawing> {
    let mut identity = None;
    let mut referenced = None;
    let mut system = false;
    let mut identified = false;
    for (k, column) in object.iter().filter_map(|&c| desc.columns.get(c)).enumerate() {
        let given = given_at(source, k);
        if column.generation().is_some() && given != Given::Defaulted {
            let msg = format!(
                "[ISO/IEC 9075-2:2023 {}] column {} is a generated column, so it is given only DEFAULT",
                source.generated_rule(),
                column.name
            );
            return Err(placed(rule(msg), given.at()));
        }
        // [EXTENSION] (§4.2) A node's or edge's identity is the table's, and
        // one is given it only as OVERRIDING SYSTEM VALUE gives a
        // system-generated self-referencing column one (RULES.md D4179).
        if column.graph_column().is_some_and(|g| g.sequence().is_some()) && given != Given::Defaulted {
            if overriding != Some(Overriding::System) {
                let msg = format!(
                    "[EXTENSION] column {} is the identity of a node or edge (§4.2), so a value is given it only with OVERRIDING SYSTEM VALUE",
                    column.name
                );
                return Err(placed(rule(msg), given.at()));
            }
            identified = true;
        }
        if let Some(id) = column.identity() {
            identity = Some((column.name.as_str(), id.always, given));
        }
        if column.system_time().is_some() && given != Given::Defaulted && overriding != Some(Overriding::User) {
            let msg = format!(
                "[ISO/IEC 9075-2:2023 {}] column {} is a system-time period column, so a value is given it only with OVERRIDING USER VALUE",
                source.system_time_rule(),
                column.name
            );
            return Err(placed(rule(msg), given.at()));
        }
        system |= column.system_time().is_some() && given != Given::Defaulted;
        if column.generated_reference() {
            referenced = Some(column.name.as_str());
        }
    }
    // [SR13d ii] OVERRIDING USER VALUE of a system-time period column
    // given a value is written whatever the other columns.
    // [EXTENSION] An identity of a node or edge given is what the override
    // clause is written for, where the table has no identity column.
    let written_for = system || (identified && identity.is_none());
    let refused = if written_for { None } else { override_refused(identity, (overriding, referenced), source.override_rules()) };
    if let Some((msg, at)) = refused {
        return Err(placed(rule(msg), at));
    }
    let drawn =
        identity.is_none() || overriding == Some(Overriding::User) || matches!(source, Inserted::Source(InsertSource::DefaultValues));
    let reference = referenced.is_none() || overriding != Some(Overriding::System);
    Ok(Drawing { identity: drawn, reference, inserting: true, identified })
}

/// The identity column an INSERT inserts into, its name, whether its
/// values are always generated, and whether it is given values, and
/// where.
type IdentityGiven<'a> = Option<(&'a str, bool, Given)>;

/// [ISO/IEC 9075-2:2023 §14.11 SR13] Why the `<override clause>`
/// `overriding` may not be written, or must be, of an INSERT into the
/// identity column `identity`, and into the system-generated or derived
/// self-referencing column `referenced`, an object column, and where, if
/// it says.
fn override_refused(
    identity: IdentityGiven<'_>,
    (overriding, referenced): (Option<Overriding>, Option<&str>),
    [rule, always, by_default, self_referencing]: [&str; 4],
) -> Option<(String, Option<usize>)> {
    let cited = "[ISO/IEC 9075-2:2023";
    if let Some(name) = referenced {
        // [SR13a] The override clause written, as SR13c still limits it.
        return match (identity, overriding) {
            (_, None) => Some((
                format!(
                    "{cited} {self_referencing}] self-referencing column {name} is system-generated or derived, so it is inserted into only with OVERRIDING SYSTEM VALUE or OVERRIDING USER VALUE"
                ),
                None,
            )),
            (Some((id, false, _)), Some(Overriding::System)) => Some((
                format!(
                    "{cited} {by_default}] identity column {id} is GENERATED BY DEFAULT, so its <override clause> is OVERRIDING USER VALUE"
                ),
                None,
            )),
            (None | Some((_, true, _)), Some(_)) | (Some((_, false, _)), Some(Overriding::User)) => None,
        };
    }
    match (identity, overriding) {
        (None, Some(_)) => Some((
            format!(
                "{cited} {rule}] an <override clause> is written only to insert into an identity column or a system-generated or derived self-referencing column"
            ),
            None,
        )),
        (Some((name, true, given @ (Given::Queried | Given::At(_)))), None) => Some((
            format!(
                "{cited} {always}] identity column {name} is GENERATED ALWAYS, so a value is given it only with OVERRIDING SYSTEM VALUE or OVERRIDING USER VALUE"
            ),
            given.at(),
        )),
        (Some((name, true, Given::Defaulted)), Some(_)) => {
            Some((format!("{cited} {rule}] identity column {name} is given no value, so no <override clause> is written"), None))
        }
        (Some((name, false, _)), Some(Overriding::System)) => Some((
            format!(
                "{cited} {by_default}] identity column {name} is GENERATED BY DEFAULT, so its <override clause> is OVERRIDING USER VALUE"
            ),
            None,
        )),
        (None, None)
        | (Some((_, true, Given::Queried | Given::At(_))), Some(_))
        | (Some((_, true, Given::Defaulted)), None)
        | (Some((_, false, _)), None | Some(Overriding::User)) => None,
    }
}
