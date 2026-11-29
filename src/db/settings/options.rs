//! \[EXTENSION\] The options a plug-in declares of every table or index
//! (RULES.md D41), as `Database::declare_table_option` and
//! `Database::declare_index_option` check them and take the values given
//! before.

use crate::error::{Code, Result, SqlError};
use crate::settings;
use crate::storage::TableOption;
use crate::value::Value;

/// The misuse of the API that declares an option (SQLCODE -910).
fn misuse(what: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[DESIGN] {what}"))
}

/// Refuses `option`, an option of every table or index as `(article,
/// what)` names it, if its name is not an `<identifier>`'s, it is
/// `declared` already, or its default is not of its kind.
///
/// # Errors
///
/// SQLCODE -910, saying which.
pub(super) fn new_option((article, what): (&str, &str), option: &TableOption, declared: bool) -> Result<()> {
    let name = &option.name;
    if name.is_empty() || name.chars().count() > crate::lexer::MAX_IDENTIFIER_LENGTH {
        return Err(misuse(&format!("{name} is not {article} {what} option's name")));
    }
    if declared {
        return Err(misuse(&format!("the {what} option {name} is declared")));
    }
    settings::accepted(name, &option.kind, &option.default).map(drop)
}

/// The options `options` of the table or index `of`, with the value of
/// `option` they were given before, as the database was opened again,
/// taken of the option's kind now. None if they give it no value.
///
/// # Errors
///
/// SQLCODE -910 if that value is not of its kind.
pub(super) fn retaken(
    option: &TableOption,
    of: &dyn std::fmt::Display,
    options: &[(String, Value)],
) -> Result<Option<Vec<(String, Value)>>> {
    let Some((_, v)) = options.iter().find(|(n, _)| *n == option.name) else { return Ok(None) };
    let taken = settings::accepted(&option.name, &option.kind, v).map_err(|e| misuse(&format!("{of}: {}", e.msg)))?;
    let mut out = options.to_vec();
    out.iter_mut().filter(|(n, _)| *n == option.name).for_each(|(_, value)| *value = taken.clone());
    Ok(Some(out))
}
