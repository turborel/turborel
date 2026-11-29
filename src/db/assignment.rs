//! The rows a statement writes and the values it returns. This file holds
//! WITH CHECK OPTION [X3.135-1986 §6.5 GR3] (`db/integrity.rs` checks the
//! constraints), the candidate row of an UPDATE [X3.135-1986 §8.11,
//! §8.12], and assignment to FETCH and SELECT targets [X3.135-1986 §8.6,
//! §8.10].

mod element;

use super::write::Written;
use super::{Completion, api, rule};
use crate::ast::{ParameterSpecification, TargetKind};
use crate::binder::{OutColumn, ViewCheck};
use crate::catalog::{CheckLevels, TableDesc};
use crate::error::{At, Code, Result, SqlError, SqlState, Subject, fail_with};
use crate::exec::{Drawn, HeldRows, Subqueries, eval, eval_cond};
use crate::logical::{Cond, Expr, Truth, expr_columns};
use crate::params::Params;
use crate::storage::{Row, RowId};
use crate::value::cast::cast;
use crate::value::{CharString, DataType, Decimal, Value, assign};

/// [ISO/IEC 9075:1992 §11.19 GR11] Rows inserted or updated by an update
/// operation, which spans the views WITH CHECK OPTION `checks`, are rows of
/// each [X3.135-1986 §6.5 GR3a; `rule`, cited in full, X3.135-1986 §8.7
/// GR2, §8.11 GR5 or §8.12 GR4, or ISO/IEC 9075-2:2023 §14.12 GR7], their
/// subqueries run by `subqueries`. \[GR12\] They are checked at the end of
/// the statement, once each row is changed, since the subqueries may read
/// the table changed [§7.9 SR12d].
pub(super) fn check_option<'r>(
    checks: &[ViewCheck],
    rows: impl IntoIterator<Item = &'r Row>,
    (rule, subqueries): (&str, &dyn Subqueries),
) -> Result<()> {
    if checks.is_empty() {
        return Ok(());
    }
    for row in rows {
        for check in checks {
            check_row(check, row, rule, subqueries)?;
        }
    }
    Ok(())
}

/// `check_option` of one row, against one view. A view CASCADED refuses a
/// row that does not appear in it \[GR11a\]. One LOCAL refuses a row that
/// appears in the table its query reads but not in it \[GR11b\].
fn check_row(check: &ViewCheck, row: &Row, rule: &str, subqueries: &dyn Subqueries) -> Result<()> {
    let holds = |cond: &Option<Cond>| cond.as_ref().map_or(Ok(true), |c| eval_cond(c, row, subqueries).map(|t| t == Truth::True));
    let refused = match check.levels {
        CheckLevels::Cascaded => !(holds(&check.own)? && holds(&check.below)?),
        CheckLevels::Local => !holds(&check.own)? && holds(&check.below)?,
    };
    if !refused {
        return Ok(());
    }
    let (view, levels) = (&check.view, if check.levels == CheckLevels::Local { "LOCAL" } else { "CASCADED" });
    let msg = format!("[ISO/IEC 9075:1992 §11.19 GR11; {rule}] the row is not in view {view}, defined WITH {levels} CHECK OPTION");
    // [§18.1 GR3i] The condition is about the view.
    Err(SqlError::new(Code::Constraint, msg).with_state(SqlState::WITH_CHECK_OPTION_VIOLATION).about(Subject::table(view.parts())))
}

/// The columns the `<set clause>`s of `w` give values to, and each
/// generated column whose expression references one [ISO/IEC 9075-2:2023
/// §15.14 GR4a].
pub(super) fn set_columns(w: &Written) -> Vec<usize> {
    set_columns_of(w.set(), &w.bound.generated)
}

/// The columns the `<set clause>`s `set` give values to, and each of the
/// generated columns `generated` whose expression references one
/// [ISO/IEC 9075-2:2023 §15.14 GR4a].
pub(super) fn set_columns_of(set: &[(usize, Option<Expr>)], generated: &[(usize, Expr)]) -> Vec<usize> {
    let mut columns: Vec<usize> = set.iter().map(|(c, _)| *c).collect();
    for (at, e) in generated {
        let mut used = Vec::new();
        expr_columns(e, &mut used);
        if used.iter().any(|u| columns.contains(u)) && !columns.contains(at) {
            columns.push(*at);
        }
    }
    columns
}

/// [X3.135-1986 §8.11 GR3-GR4, §8.12 GR2-GR3] The candidate row, a copy of
/// the object row with each SET value. Every value is computed from the
/// object row "before any value of the object row is updated", its
/// subqueries run by `subqueries`.
pub(super) fn candidate(w: &Written, old: &Row, (assign_rule, subqueries): (&str, &dyn Subqueries)) -> Result<Row> {
    let assigned = Assigned { desc: &w.bound.desc, set: w.set(), generated: &w.bound.generated };
    assigned.candidate((old, old), (assign_rule, subqueries))
}

/// \[DESIGN\] RULES.md D912. `candidate`, made of the object row `old`
/// itself. Every SET value is computed from it and assigned to its
/// column's type before any is placed, as `candidate` computes them, and
/// then each takes its column's place in the row, so no value the update
/// leaves is copied.
///
/// # Errors
///
/// As `candidate`.
pub(super) fn candidate_of(w: &Written, old: Row, (assign_rule, subqueries): (&str, &dyn Subqueries)) -> Result<Row> {
    let a = Assigned { desc: &w.bound.desc, set: w.set(), generated: &w.bound.generated };
    // [ISO/IEC 9075-2:2023 §4.29.1] The row's draws of one generator are one.
    let subqueries = &Drawn::new(subqueries);
    let mut values = Vec::with_capacity(a.set.len());
    for (i, value) in a.set {
        let v = match value {
            None => Value::Null,
            Some(e) => eval(e, &old, subqueries)?,
        };
        let Some(column) = a.desc.columns.get(*i).filter(|_| *i < old.len()) else {
            return Err(api(format!("[DESIGN] {} has no column {i}", a.desc.name)));
        };
        values.push(assign(v, &column.data_type, assign_rule)?);
    }
    let mut new = old;
    for ((i, _), value) in a.set.iter().zip(values) {
        if let Some(slot) = new.get_mut(*i) {
            *slot = value;
        }
    }
    generated(&a, &mut new, subqueries)?;
    Ok(new)
}

/// [ISO/IEC 9075-2:2023 §15.14 GR9] Each generated column of `a` given its
/// value, of the row `new` so made.
fn generated(a: &Assigned<'_>, new: &mut Row, subqueries: &dyn Subqueries) -> Result<()> {
    let desc = a.desc;
    let missing = |at: usize| api(format!("[DESIGN] {} has no column {at}", desc.name));
    for (at, e) in a.generated {
        let column = desc.columns.get(*at).ok_or_else(|| missing(*at))?;
        let v = assign(eval(e, new, subqueries)?, &column.data_type, "ISO/IEC 9075-2:2023 §15.14 GR9")?;
        *new.get_mut(*at).ok_or_else(|| missing(*at))? = v;
    }
    Ok(())
}

/// [ISO/IEC 9075:1992 §13.10 GR6] Each row of `objects` with the values
/// the UPDATE `w` gives it, every value computed before any row is
/// updated, as a subquery of one may read the table; \[EXTENSION\] not a
/// row the statement moved there from another partition (RULES.md D155).
///
/// # Errors
///
/// As `candidate` fails, or the spill area.
pub(super) fn changes_of(
    st: &super::State,
    w: &Written,
    objects: HeldRows<(RowId, Row)>,
    (effects, subqueries): (&super::integrity::Effects<'_>, &dyn Subqueries),
) -> Result<HeldRows<(RowId, Row, Row)>> {
    let mut changes = HeldRows::new(st.list_space());
    for object in objects {
        let (id, old) = object?;
        if !effects.moved_in(&w.bound.table, id) {
            let new = candidate(w, &old, ("ISO/IEC 9075:1992 §13.10 GR8", subqueries))?;
            changes.push((id, old, new))?;
        }
    }
    Ok(changes)
}

/// What an update assigns. It holds the table's description and its
/// `<set clause>`s, each column's position and value (`None` is NULL). It
/// also holds its generated columns, each by its position and expression.
pub(super) struct Assigned<'a> {
    pub(super) desc: &'a TableDesc,
    pub(super) set: &'a [(usize, Option<Expr>)],
    pub(super) generated: &'a [(usize, Expr)],
}

impl Assigned<'_> {
    /// The candidate row of the object row `old`, as `candidate` makes it,
    /// each SET value computed from the row `read`. That is `old` itself, or
    /// of a MERGE the row `old` is joined to its matching row in [ISO/IEC
    /// 9075-2:2023 §14.12 GR6a i 1 B III].
    ///
    /// # Errors
    ///
    /// A value fails, or is not assignable to its column.
    pub(super) fn candidate(&self, (old, read): (&Row, &Row), (assign_rule, subqueries): (&str, &dyn Subqueries)) -> Result<Row> {
        assigned(self, (old, read), (assign_rule, subqueries))
    }
}

/// The candidate row `assigned` makes of `old`, its SET values computed
/// from `read` (`Assigned::candidate`).
fn assigned(a: &Assigned<'_>, (old, read): (&Row, &Row), (assign_rule, subqueries): (&str, &dyn Subqueries)) -> Result<Row> {
    // [ISO/IEC 9075-2:2023 §4.29.1] The row's draws of one generator are one.
    let subqueries = &Drawn::new(subqueries);
    // A column the update sets is not copied from the row before, as its
    // value is replaced.
    let mut new: Row =
        old.iter().enumerate().map(|(i, v)| if a.set.iter().any(|(at, _)| *at == i) { Value::Null } else { v.clone() }).collect();
    let desc = a.desc;
    for (i, value) in a.set {
        let v = match value {
            None => Value::Null,
            Some(e) => eval(e, read, subqueries)?,
        };
        let (Some(slot), Some(column)) = (new.get_mut(*i), desc.columns.get(*i)) else {
            return Err(api(format!("[DESIGN] {} has no column {i}", desc.name)));
        };
        *slot = assign(v, &column.data_type, assign_rule)?;
    }
    generated(a, &mut new, subqueries)?;
    Ok(new)
}

/// [X3.135-1986 §8.6 SR2-SR3, §8.10 SR3-SR4] That there are as many targets
/// as columns, and each column's type is assignable to its target.
pub(crate) fn check_targets(
    columns: &[OutColumn],
    targets: &[ParameterSpecification],
    params: &Params,
    count_rule: &str,
    type_rule: &str,
) -> Result<()> {
    if columns.len() != targets.len() {
        // At the first target too many, or the first of too few.
        let at = targets.get(columns.len()).or(targets.first()).map_or(0, |t| t.at);
        let msg = format!("[X3.135-1986 {count_rule}] {} targets for {} columns", targets.len(), columns.len());
        return Err(rule(msg)).or_at(at);
    }
    for (c, t) in columns.iter().zip(targets) {
        check_target(c, t, params, type_rule).or_at(t.at)?;
    }
    Ok(())
}

/// [ISO/IEC 9075-4:2006 draft §14.5 SR8, SR10] The declared type of
/// what the `<assignment target>` `t` assigns. Of an element of an array it
/// is the element type, and of a new row's column, one a target may assign.
///
/// # Errors
///
/// SQLCODE -103 if there is no such target, or it is no site of store
/// assignment.
pub(crate) fn assignment_type(params: &Params, t: &ParameterSpecification) -> Result<DataType> {
    match t.kind {
        TargetKind::Parameter => {
            return Err(rule(format!("[ISO/IEC 9075-4:2006 draft §14.5 SR8] {} is no SQL variable, parameter or new row column", t.name)));
        }
        TargetKind::Transition => params.check_transition(&t.name)?,
        TargetKind::Routine => {}
    }
    element::target_type(params, t, target_type(params, t)?)
}

/// Whether column `c` can be assigned to target `t`, as `type_rule` says.
/// Of an element of an array it is assigned to the element type [ISO/IEC
/// 9075-2:2023 §6.4 SR8b].
fn check_target(c: &OutColumn, t: &ParameterSpecification, params: &Params, type_rule: &str) -> Result<()> {
    let target = element::target_type(params, t, target_type(params, t)?)?;
    // [ISO/IEC 9075-2:2023 §9.2 SR2] A new transition variable column, or
    // an SQL parameter, is a site of store assignment.
    let site = match t.kind {
        TargetKind::Parameter => None,
        TargetKind::Transition => {
            params.check_transition(&t.name)?;
            Some("new row column")
        }
        TargetKind::Routine => Some("SQL parameter"),
    };
    if let Some(site) = site {
        if crate::binder::assignable(&target, &c.data_type) {
            return Ok(());
        }
        let of = if t.element.is_some() { "an element of " } else { "" };
        let msg = format!("[ISO/IEC 9075-2:2023 §9.2 SR2] a {} column cannot be stored in {of}{site} {} ({target})", c.data_type, t.name);
        return Err(rule(msg));
    }
    // [ISO/IEC 9075:1992 §9.1 SR2] A character string goes to a character
    // string, a number to a number. SQL-86's rule that only an exact one go
    // to an exact target is Entry SQL's [§13.3, §13.5, Leveling Rules].
    // [ISO/IEC 9075-2:2023 §4.9.6] A distinct type's value goes to a host
    // target as its from-sql function's result, of its source (ID048).
    if target.is_character() != c.data_type.represented().is_character() {
        return Err(rule(format!(
            "[X3.135-1986 {type_rule}; ISO/IEC 9075:1992 §9.1 SR2] a {} column cannot be assigned to {} ({target})",
            c.data_type, t.name
        )));
    }
    if let Some(ind) = &t.indicator {
        params.check_indicator(ind)?;
    }
    Ok(())
}

/// [X3.135-1986 §8.6 GR8-GR10, §8.10 GR7-GR9] Assigns a row's values to
/// targets. The completion is the first warning an assignment raises, if
/// one does [ISO/IEC 9075:1992 §9.1 GR3b, GR3e, GR3g, GR3h, GR3j].
/// `null_rule` and `assign_rule` are cited in full, the latter's case of
/// an exact or approximate target appended to it, d or e.
pub(crate) fn assign_targets(
    values: &[Value],
    targets: &[ParameterSpecification],
    params: &mut Params,
    null_rule: &str,
    assign_rule: &str,
) -> Result<Completion> {
    let mut warning = None;
    for (v, t) in values.iter().zip(targets) {
        let raised = assign_target(v, t, params, (null_rule, assign_rule)).or_at(t.at)?;
        warning = warning.or(raised);
    }
    Ok(warning.map_or(Completion::Success, Completion::Warning))
}

/// [X3.135-1986 §8.6 GR8-GR10, §8.10 GR7-GR9] Assigns `fetched` to the
/// target `spec`, citing `null_rule` and `assign_rule`. Returns the warning
/// it raises, if any.
fn assign_target(
    fetched: &Value,
    spec: &ParameterSpecification,
    params: &mut Params,
    (null_rule, assign_rule): (&str, &str),
) -> Result<Option<SqlState>> {
    let int = |n: i64| Value::Exact(Decimal::new(i128::from(n), 0));
    // [ISO/IEC 9075-2:2023 §6.4 SR7, §9.2] A new transition variable
    // column takes the value by store assignment, null too. Of an element it
    // takes the array with that element the value [§14.5 GR5b i 1].
    match spec.kind {
        TargetKind::Parameter => {}
        TargetKind::Transition => {
            let value = element::assigned(params, spec, fetched.clone())?;
            params.assign_transition(&spec.name, value, "ISO/IEC 9075-2:2023 §9.2")?;
            return Ok(None);
        }
        // [ISO/IEC 9075-2:2023 §9.2] An SQL parameter takes it so, null too.
        TargetKind::Routine => {
            let value = element::assigned(params, spec, fetched.clone())?;
            params.assign_routine((spec.qualifier.as_deref(), &spec.name), value, "ISO/IEC 9075-2:2023 §9.2")?;
            return Ok(None);
        }
    }
    let target = target_type(params, spec)?;
    if fetched.is_null() {
        // "If v is the null value, then an indicator shall be specified
        // for V, and that indicator is set to -1."
        let Some(ind) = &spec.indicator else {
            return fail_with(
                Code::Data,
                SqlState::NULL_VALUE_NO_INDICATOR,
                format!("[{null_rule}] the value is null, and target {} has no indicator parameter", spec.name),
            );
        };
        params.set(ind, int(-1));
        return Ok(None);
    }
    let (value, indicator, warning) = retrieved(fetched, &target, assign_rule)?;
    params.set(&spec.name, value);
    if let Some(ind) = &spec.indicator {
        params.set(ind, int(indicator));
    }
    Ok(warning)
}

/// [ISO/IEC 9075:1992 §9.1 GR2, GR3] `fetched`, not null, as a target of
/// type `target` takes it. Returns the value, the target's indicator, and
/// the warning raised, if any. `assign_rule` is cited of a number.
fn retrieved(fetched: &Value, target: &DataType, assign_rule: &str) -> Result<(Value, i64, Option<SqlState>)> {
    let cut = Some(SqlState::STRING_TRUNCATED);
    match (target, fetched) {
        // [X3.135-1986 §8.6 GR10a-c; §9.1 GR3a-c] The first L characters,
        // or padded with spaces to length L.
        // [ISO/IEC 9075-2:2023 §6.1 SR16b] In octets, of a length in octets.
        (DataType::Character { length, units }, Value::Char(s)) => {
            let (m, l) = (units.count(s), usize::try_from(*length).unwrap_or(usize::MAX));
            if m > l {
                let kept = units.prefix(s, l);
                let padded = CharString::padded(kept, l.saturating_sub(units.count(kept)));
                return Ok((Value::Char(padded), indicator_of(m)?, cut));
            }
            // Of its length already, it is itself, its buffer shared.
            Ok((Value::Char(if m == l { s.clone() } else { CharString::padded(s, l.saturating_sub(m)) }), 0, None))
        }
        // [§9.1 GR3d, GR3e] As it is, or its first L characters.
        (DataType::Varying { length, units }, Value::Char(s)) => {
            let (m, l) = (units.count(s), usize::try_from(*length).unwrap_or(usize::MAX));
            if m > l {
                return Ok((Value::Char(units.prefix(s, l).into()), indicator_of(m)?, cut));
            }
            Ok((Value::Char(s.clone()), 0, None))
        }
        // [ISO/IEC 9075-2:2023 §9.1 GR7h-GR7l] As it is, its first L
        // octets, or a fixed length's padded with X'00' octets, as CAST
        // fits them [§6.13 GR13].
        (DataType::Binary { length } | DataType::VarBinary { length }, Value::Binary(b)) => {
            let value = cast(fetched.clone(), target)?;
            if b.len() > *length {
                return Ok((value, indicator_of(usize::try_from(b.len()).unwrap_or(usize::MAX))?, cut));
            }
            Ok((value, 0, None))
        }
        // [X3.135-1986 §8.6 GR10d, GR10e; §9.1 GR3k] Exact, or approximate.
        (target_type, value) => {
            let case = if let DataType::Approximate { .. } = target_type { "e" } else { "d" };
            Ok((assign(value.clone(), target_type, &format!("{assign_rule}{case}; ISO/IEC 9075:1992 §9.1 GR3k"))?, 0, None))
        }
    }
}

/// [ISO/IEC 9075:1992 §9.1 GR2a] The indicator of a string of length `m`
/// cut to fit.
fn indicator_of(m: usize) -> Result<i64> {
    i64::try_from(m).map_err(|_| {
        SqlError::new(Code::Data, format!("[ISO/IEC 9075:1992 §9.1 GR2a] a value of length {m} is too long for its indicator"))
            .with_state(SqlState::INDICATOR_OVERFLOW)
    })
}

/// The declared type of the target `spec`. Of an SQL variable or parameter
/// it is the one its qualifier, if any, names [ISO/IEC 9075-4:2006 draft
/// §6.2]. Else it is as `declared_type` gives it.
pub(super) fn target_type(params: &Params, spec: &ParameterSpecification) -> Result<DataType> {
    if spec.kind == TargetKind::Routine {
        let missing = || {
            SqlError::new(Code::SyntaxRule, format!("[ISO/IEC 9075-2:2023 §6.8 SR1] there is no SQL parameter or variable {}", spec.name))
        };
        return params.routine_type(spec.qualifier.as_deref(), &spec.name).ok_or_else(missing);
    }
    declared_type(params, &spec.name)
}

/// The declared type of the parameter `name`. The parser has checked that it
/// is declared [X3.135-1986 §7.3 SR3]; this reports it if not.
pub(super) fn declared_type(params: &Params, name: &str) -> Result<DataType> {
    // [ISO/IEC 9075-2:2023 §11.49 SR10] A triggered action declares no
    // parameter, so a target there is a new row's column.
    params
        .get(name)
        .map(|p| p.data_type.clone())
        .or_else(|| params.transition_type(name))
        .or_else(|| params.routine_type(None, name))
        .ok_or_else(|| SqlError::new(Code::SyntaxRule, format!("[X3.135-1986 §7.3 SR3] parameter {name} is not declared")))
}

// Unit tests of the checks behind assignment (RULES.md R-TEST-2 robustness).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ColumnDesc, QualifiedName, TableDesc};
    use crate::engine::rows::ROW_STORE;
    use crate::exec::NoSubqueries;
    use crate::logical::{Expr, LogicalPlan};
    use crate::value::Spelled;

    /// Verifies: [X3.135-1986 §7.3 SR3] an undeclared target parameter is a
    /// Syntax Rule violation, not a panic.
    #[test]
    fn undeclared_parameters_are_reported() {
        assert_eq!(declared_type(&Params::new(), "NOPE").err().map(|e| e.code), Some(Code::SyntaxRule));
    }

    /// An UPDATE of a table of one column, setting `set`, its generated
    /// columns `generated`.
    fn write_of(set: Vec<(usize, Option<Expr>)>, generated: Vec<(usize, Expr)>) -> Written {
        let name = QualifiedName { auth: "A".into(), ident: "T".into() };
        let column = ColumnDesc {
            name: "K".into(),
            data_type: DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Numeric },
            not_null: false,
            default: None,
            domain: None,
            collation: None,
            generated: None,
        };
        let desc = TableDesc {
            periods: Vec::new(),
            typed: None,
            name: name.clone(),
            columns: vec![column],
            constraints: vec![],
            engine: ROW_STORE.into(),
            options: Vec::new(),
            generation: 0,
            temporary: None,
        };
        let rows = LogicalPlan::Scan { table: name.clone(), names: vec!["K".into()], needed: vec![0], located: false };
        let write = crate::binder::BoundWrite {
            portion: None,
            named: name.clone(),
            table: name,
            desc,
            set,
            rows,
            checks: Vec::new(),
            auth: "A".into(),
            generated,
        };
        Written::of(write)
    }

    /// Verifies: [DESIGN] a SET of a column the table does not have is
    /// reported, not a panic.
    #[test]
    fn a_candidate_row_needs_its_columns() {
        let write = write_of(vec![(3, None)], Vec::new());
        assert_eq!(candidate(&write, &vec![Value::Null], ("§8.12 GR6", &NoSubqueries)).err().map(|e| e.code), Some(Code::Api));
    }

    /// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §15.14 GR4a] the columns an
    /// UPDATE changes are those it sets and each generated column that
    /// depends on one, once. MC/DC of the two conditions. Column 3, on column
    /// 0 and not set, is added. Column 2, on column 0 and set, is not added
    /// again. Column 4, on no column set, is not added.
    #[test]
    fn the_columns_changed_add_generated_ones_once() {
        let generated = vec![(2, Expr::Column(0)), (3, Expr::Column(0)), (4, Expr::Column(1))];
        let write = write_of(vec![(0, None), (2, None)], generated);
        assert_eq!(set_columns(&write), [0, 2, 3]);
    }
}
