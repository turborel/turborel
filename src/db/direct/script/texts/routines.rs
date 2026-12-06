//! \[EXTENSION\] The SQL-invoked routines, SQL-server modules and triggers
//! of a script (RULES.md D4174, D4175). A routine is written as its kept
//! text, and so is a module, which makes its routines. A routine whose
//! specific name was made for it, as none was written, is given that name
//! by a SPECIFIC written before its body, or a distance function's after
//! its RETURNS clause, so its copy has the same name
//! and not one made of a later order of creation [ISO/IEC 9075-2:2023
//! §11.60 SR9q]. A trigger made by a vector pipeline is the pipeline's,
//! and a trigger comes after the rows, so it fires on none of them.

use super::super::{Cx, Item, Phase, Script, Space, qualified};
use super::{horizon_needs, relations};
use crate::ast::{RoutineKind, SchemaStatement, SqlStatement};
use crate::catalog::{ModuleDesc, PipelineDesc, QualifiedName, SqlRoutineDesc, TriggerDesc, types_in};
use crate::lexer::{Tok, lex};
use crate::parser::Parser;

/// The key word that begins a routine's kept text.
const CREATE: &str = "CREATE ";
/// The word that begins a distance function's RETURNS clause.
const RETURNS: &str = "RETURNS";
/// The words that may follow a distance function's RETURNS clause.
const FOLLOWING_RETURNS: [&str; 4] = ["DETERMINISTIC", "PROPERTIES", "VALID", "LANGUAGE"];

/// Adds the routines, the modules and the triggers to `script`, the
/// routines in their order of creation, which orders those that need
/// none of each other.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) {
    let catalog = &cx.st.catalog;
    let routines = catalog.routines();
    for r in routines.iter().filter(|r| r.module.is_none() && cx.holds(&r.name.auth)) {
        script.push(routine_item(cx, r));
    }
    for m in catalog.modules().into_iter().filter(|m| cx.holds(&m.name.auth)) {
        let own: Vec<&SqlRoutineDesc> =
            routines.iter().copied().filter(|r| r.module.as_deref() == Some(m.name.ident.as_str()) && r.name.auth == m.name.auth).collect();
        script.push(module_item(cx, m, &own));
    }
    let made: Vec<QualifiedName> = catalog.embeddings().pipelines.iter().flat_map(PipelineDesc::triggers).collect();
    for t in catalog.triggers().into_iter().filter(|t| cx.holds(&t.name.auth) && !made.contains(&t.name)) {
        script.push(trigger_item(cx, t));
    }
}

/// What routine `r`'s statement needs. These are the tables and views it
/// reads, the sequence generators it draws from, what its horizon needs,
/// and the user-defined types of its parameters and result.
fn routine_needs(r: &SqlRoutineDesc) -> Vec<(Space, QualifiedName)> {
    let mut types = Vec::new();
    r.parameters.iter().for_each(|p| types_in(&p.data_type, &mut types));
    r.returns.iter().for_each(|t| types_in(t, &mut types));
    let mut needs: Vec<(Space, QualifiedName)> = relations(&r.reads).collect();
    needs.extend(r.sequences.iter().map(|s| (Space::Sequence, s.clone())));
    needs.extend(horizon_needs(&r.horizon));
    needs.extend(types.into_iter().map(|t| (Space::Type, t)));
    if let Some((udt, _)) = &r.method {
        needs.push((Space::Type, udt.clone()));
    }
    needs
}

/// The statement of routine `r`, of no module. A method is its CREATE
/// METHOD, whose specific name is its method specification's.
fn routine_item(cx: &Cx<'_>, r: &SqlRoutineDesc) -> Item {
    let (kind, sql) = match (&r.method, r.kind) {
        (Some(_), RoutineKind::Function | RoutineKind::Procedure) => ("METHOD", r.text.clone()),
        (None, RoutineKind::Function) => ("FUNCTION", specified(r, &r.text)),
        (None, RoutineKind::Procedure) => ("PROCEDURE", specified(r, &r.text)),
    };
    Item::new(Phase::Before, kind, sql)
        .defining(Space::Routine, &r.specific)
        .of(&r.name)
        .needing_all(routine_needs(r))
        .naming(&r.schema)
        .acted_by(cx.acting(&r.name.auth))
}

/// `text`, routine `r`'s definition, with its specific name written
/// before its body if the text writes none (RULES.md D4175). A distance
/// function's is written after its RETURNS clause, as its body there is
/// its literal.
fn specified(r: &SqlRoutineDesc, text: &str) -> String {
    if names_specific(text) {
        return text.to_owned();
    }
    if r.distance.is_some() {
        return after_returns(r, text);
    }
    let Some(head) = text.strip_suffix(r.body.as_str()) else { return text.to_owned() };
    format!("{} SPECIFIC {} {}", head.trim_end(), qualified(&r.specific), r.body)
}

/// `text`, distance function `r`'s definition, with SPECIFIC and its
/// specific name after its RETURNS clause. That clause ends at the first
/// word after RETURNS that begins what may follow it, which no type's
/// name holds.
fn after_returns(r: &SqlRoutineDesc, text: &str) -> String {
    let Ok(tokens) = lex(text) else { return text.to_owned() };
    let mut words = tokens.iter().skip_while(|t| word(&t.tok) != Some(RETURNS)).skip(1);
    let Some(at) = words.find(|t| word(&t.tok).is_some_and(|w| FOLLOWING_RETURNS.contains(&w))) else { return text.to_owned() };
    let byte = text.char_indices().nth(at.start).map_or(text.len(), |(b, _)| b);
    let Some((head, tail)) = text.split_at_checked(byte) else { return text.to_owned() };
    format!("{head}SPECIFIC {} {tail}", qualified(&r.specific))
}

/// The word `tok` is, a key word or an identifier, none if it is another
/// token.
fn word(tok: &Tok) -> Option<&str> {
    match tok {
        Tok::KeyWord(w) => Some(*w),
        Tok::Identifier(w) => Some(w.as_str()),
        Tok::ExactNumeric(_)
        | Tok::ApproximateNumeric(_)
        | Tok::CharacterString(_)
        | Tok::BinaryString(_)
        | Tok::Introducer(_)
        | Tok::LargeObjectLength(_)
        | Tok::Delimiter(_)
        | Tok::End => None,
    }
}

/// Whether `text`, a routine's definition, writes its specific name, or
/// is not read as a routine's definition and so is left alone.
fn names_specific(text: &str) -> bool {
    let parsed = Parser::with_extensions(text, true).and_then(|mut p| p.sql_statement());
    if let Ok(SqlStatement::Schema { statement: SchemaStatement::Routine(r), .. }) = parsed {
        return r.specific.is_some();
    }
    true
}

/// The statement of module `m`, whose routines are `own`. Each routine
/// whose specific name was made for it is given it in the module's text
/// (RULES.md D4175). The module's name written without a schema is of
/// its own schema, the default schema as it runs (D4174).
fn module_item(cx: &Cx<'_>, m: &ModuleDesc, own: &[&SqlRoutineDesc]) -> Item {
    let mut text = m.text.clone();
    let mut needs = Vec::new();
    for r in own {
        let written = r.text.strip_prefix(CREATE).unwrap_or(&r.text);
        let given = specified(r, &r.text);
        let given = given.strip_prefix(CREATE).unwrap_or(&given);
        text = text.replacen(written, given, 1);
        needs.extend(routine_needs(r));
    }
    let mut item = Item::new(Phase::Before, "MODULE", text).needing_all(needs).naming(&m.name.auth).acted_by(cx.acting(&m.name.auth));
    item.defines.extend(own.iter().map(|r| (Space::Routine, r.specific.clone())));
    item.defining(Space::Module, &m.name)
}

/// The statement of trigger `t`, after the rows. It needs its table, what
/// its action reads and draws from, and what its horizon needs. Triggers
/// are added in their order of creation, which orders those of one table
/// and event as they execute [ISO/IEC 9075-2:2023 §11.49 GR5j].
fn trigger_item(cx: &Cx<'_>, t: &TriggerDesc) -> Item {
    Item::new(Phase::After, "TRIGGER", t.text.clone())
        .defining(Space::Other, &t.name)
        .needing(Space::Relation, &t.table)
        .needing_all(relations(&t.reads))
        .needing_all(t.sequences.iter().map(|s| (Space::Sequence, s.clone())))
        .needing_all(horizon_needs(&t.horizon))
        .naming(&t.schema)
        .acted_by(cx.acting(&t.name.auth))
}
