//! \[EXTENSION\] CREATE INDEX, DROP INDEX and ALTER INDEX in SQL (RULES.md
//! D34, D41). They are the statements of `Database::create_index`,
//! `drop_index` and the index options. An index is built while
//! transactions go on writing its table (`db/indexes.rs`), so these run
//! outside a transaction, each made at once. Only the owner of the table's
//! schema runs them, as for ALTER TABLE [ISO/IEC 9075:1992 §11.10 AR1]. An
//! index takes no UNIQUE, because a UNIQUE constraint makes its own
//! [X3.135-1986 §6.4].

use std::sync::Arc;

use super::alter::value_of;
use super::indexes::IndexSpec;
use super::{Completion, Session, State};
use crate::ast::{IndexMaintenance, IndexStatement, TableOptionValue};
use crate::binder::{bind_key, qualify};
use crate::catalog::{IndexDesc, QualifiedName, TableDesc};
use crate::error::{At, Code, Result, SqlError, fail};
use crate::index::BTREE_METHOD;
use crate::index::fulltext::RANKING_OPTION;
use crate::parser::Parser;
use crate::settings::FUNCTION_CALLS;
use crate::storage::chosen;
use crate::value::Value;

mod hybrid_altered;
mod hybrid_embedded;
mod hybrid_settled;

/// \[EXTENSION\] The most rounds of maintenance MERGE DELTA runs.
const MOST_MERGE_ROUNDS: usize = 1 << 16;

/// A Syntax Rule of this extension broken (SQLCODE -103).
fn refused(message: &str) -> SqlError {
    SqlError::new(Code::SyntaxRule, format!("[EXTENSION] {message}"))
}

/// \[EXTENSION\] Checks that the key parts `expressions` of index `name` on
/// `desc`, by `method`, are admitted (RULES.md D92). Each binds over the
/// table's row and can raise nothing, and only an index of a method that
/// keys expressions (`IndexMethod::keys_expressions`) has one. An error is
/// placed at the expression.
///
/// # Errors
///
/// SQLCODE -103 if one is not admitted, or the method keys none.
fn admitted(st: &State, (desc, name): (&TableDesc, &str), method: &str, expressions: &[(usize, String, usize)]) -> Result<()> {
    let keyed = st.methods.get(method).is_some_and(|m| m.keys_expressions());
    for (_, text, at) in expressions {
        if !keyed {
            let message =
                format!("a {method} index has no key part that is an expression, as its method keys columns alone (RULES.md D92)");
            return Err(refused(&message)).or_at(*at);
        }
        // A key part is read as the statement wrote it (RULES.md D74).
        let _calls = Parser::refusing_calls(text, st.settings.is_on(FUNCTION_CALLS));
        bind_key(st, desc, (name, text)).or_at(*at)?;
    }
    Ok(())
}

impl Session {
    /// SQLCODE -917 if this session is in a transaction, since an index
    /// statement runs outside one.
    fn outside_transaction(&self) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            return fail(
                Code::TransactionState,
                "[EXTENSION] an index statement runs outside a transaction: commit or roll back first".to_owned(),
            );
        }
        Ok(())
    }

    /// \[EXTENSION\] Runs the index statement `stmt` on `st`.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 in a transaction. SQLCODE -104 if the session's
    /// identifier does not own the table's schema. SQLCODE -103 for a
    /// table, column, method, index or option not there, or a value not of
    /// its option's kind. Those of `Database::create_index` and
    /// `drop_index`.
    pub(super) fn index_statement(&self, st: &Arc<State>, stmt: &IndexStatement) -> Result<Completion> {
        // [DESIGN] Its fills take the session's settings and its cancel (RULES.md D1523).
        super::fill::asking(super::fill::Asked::of(st, Some(self.canceller())), || self.index_statement_run(st, stmt))
    }

    /// `index_statement`'s work.
    fn index_statement_run(&self, st: &Arc<State>, stmt: &IndexStatement) -> Result<Completion> {
        self.outside_transaction()?;
        match stmt {
            IndexStatement::Create { name: (name, name_at), table, columns, expressions, storage } => {
                let qn = qualify(table, &self.default_schema());
                self.owns(st, &qn)?;
                let desc = st.catalog.table(&qn).ok_or_else(|| refused(&format!("{qn} is not a base table"))).or_at(table.at)?;
                for (column, at) in columns {
                    if desc.column(column).is_none() {
                        return Err(refused(&format!("{qn} has no column {column}"))).or_at(*at);
                    }
                }
                let method = match &storage.engine {
                    Some((given, at)) => method_named(st, given).or_at(*at)?,
                    None => BTREE_METHOD.to_owned(),
                };
                if st.catalog.index(name).is_some() || st.template(name).is_some() {
                    return Err(refused(&format!("an index named {name} already exists"))).or_at(*name_at);
                }
                let options = options_of(st, &method, &storage.options)?;
                admitted(st, (desc, name), &method, expressions)?;
                let columns: Vec<String> = columns.iter().map(|(c, _)| c.clone()).collect();
                let expressions = expressions.iter().map(|(part, text, _)| (*part, text.clone())).collect();
                // An index of a method that holds keys with a null, as a
                // hybrid index's parts each hold their own column's value
                // (`IndexMethod::holds_nulls`).
                let nulls = st.methods.get(&method).is_some_and(|m| m.holds_nulls(columns.len()));
                self.index_made(st, &IndexSpec { name: name.clone(), table: qn, columns, method, options, nulls, expressions })?;
            }
            // [GS §13.2] It runs as the CREATE INDEX it is.
            IndexStatement::Adjacency(_) => return self.index_statement(st, &self.adjacency_create(st, stmt)?),
            // They run as the CREATE INDEX statements they are (RULES.md D149, D150).
            IndexStatement::Labels(_) | IndexStatement::Reachability(_) => self.graph_indexes_made(st, stmt)?,
            IndexStatement::Drop { name: (name, at) } => {
                let ix = self.index_owned(st, name).or_at(*at)?;
                if ix.unique {
                    return Err(refused(&format!("index {name} is a UNIQUE constraint's: drop the constraint"))).or_at(*at);
                }
                self.index_dropped(&ix)?;
            }
            IndexStatement::Alter { name: (name, at), options } => {
                let ix = self.index_owned(st, name).or_at(*at)?;
                // Each option is checked first, so a refusal is placed at it.
                options_of(st, &ix.method, options)?;
                let given: Vec<(String, Option<Value>)> =
                    options.iter().map(|o| (o.name.clone(), o.value.as_ref().map(value_of))).collect();
                self.index_altered(st, &ix, &given, false)?;
            }
            IndexStatement::Maintain { name: (name, at), action } => {
                let ix = self.index_owned(st, name).or_at(*at)?;
                self.maintain_index(st, &ix, action)?;
            }
        }
        Ok(Completion::Success)
    }

    /// \[EXTENSION\] ALTER INDEX REBUILD, MERGE DELTA, LOAD or UNLOAD of
    /// `ix`, of vector_standard §10.6. REBUILD builds it again
    /// of its options and the parameters given, each named as CREATE
    /// VECTOR INDEX names it (`parser::option_of`). MERGE DELTA runs its
    /// maintenance now, as the maintenance job runs it, until it has none
    /// to do. LOAD takes its structure into memory, and UNLOAD lets it go.
    fn maintain_index(&self, st: &State, ix: &IndexDesc, action: &IndexMaintenance) -> Result<()> {
        // [EXTENSION] Of a template, each index it made is maintained (RULES.md D158).
        if st.catalog.index(&ix.name).is_none() && !matches!(action, IndexMaintenance::Rebuild(_)) {
            for made in st.made_of_template(&ix.table, &ix.name) {
                let one = st.catalog.index(&made).cloned().ok_or_else(|| refused(&format!("there is no index {made}")))?;
                self.maintain_index(st, &one, action)?;
            }
            return Ok(());
        }
        match action {
            IndexMaintenance::Rebuild(parameters) => {
                let named: Vec<TableOptionValue> = parameters
                    .iter()
                    .map(|p| TableOptionValue { name: crate::parser::option_of(&ix.method, &p.name), ..p.clone() })
                    .collect();
                options_of(st, &ix.method, &named)?;
                let given: Vec<(String, Option<Value>)> = named.iter().map(|o| (o.name.clone(), o.value.as_ref().map(value_of))).collect();
                self.index_altered(st, ix, &given, true)
            }
            IndexMaintenance::MergeDelta => {
                let index = Arc::clone(st.index_of(&ix.name)?);
                let _turn = self.db.background().maintenance_turn.take("maintenance")?;
                // The rounds are bounded, so an index that always finds more to do ends.
                for _ in 0..MOST_MERGE_ROUNDS {
                    if !index.maintain()? {
                        break;
                    }
                }
                Ok(())
            }
            IndexMaintenance::Load => st.index_of(&ix.name)?.reside(true),
            IndexMaintenance::Unload => st.index_of(&ix.name)?.reside(false),
        }
    }

    /// [ISO/IEC 9075:1992 §11.10 AR1] Checks that the session's identifier
    /// owns the schema of table `qn`.
    fn owns(&self, st: &State, qn: &QualifiedName) -> Result<()> {
        if self.owns_schema(st, &qn.auth) {
            return Ok(());
        }
        fail(Code::Privilege, format!("[ISO/IEC 9075:1992 §11.10 AR1] {qn} is in a schema {} does not own", self.auth()))
    }

    /// The index `name`, of a table whose schema the session's identifier
    /// owns.
    fn index_owned(&self, st: &State, name: &str) -> Result<IndexDesc> {
        // [EXTENSION] A partitioned table's index is its template (RULES.md D158).
        let ix = st.catalog.index(name).cloned().or_else(|| st.template_index(name));
        let ix = ix.ok_or_else(|| refused(&format!("there is no index {name}")))?;
        self.owns(st, &ix.table)?;
        Ok(ix)
    }
}

/// The registered index method named `name`, in any case.
fn method_named(st: &State, name: &str) -> Result<String> {
    let found = st.methods.keys().find(|k| k.eq_ignore_ascii_case(name));
    found.cloned().ok_or_else(|| refused(&format!("there is no index method {name}")))
}

/// The options `given` of an index of `method`, each checked against its
/// kind.
///
/// # Errors
///
/// SQLCODE -103, placed at the option, for an option the method does not
/// declare, one given twice, or a value not of its kind.
fn options_of(st: &State, method: &str, given: &[TableOptionValue]) -> Result<Vec<(String, Value)>> {
    let declared = st.index_options_of(method);
    let mut options = Vec::new();
    for (n, option) in given.iter().enumerate() {
        if given.iter().take(n).any(|o| o.name.eq_ignore_ascii_case(&option.name)) {
            return Err(refused(&format!("the index option {} is given twice", option.name))).or_at(option.at);
        }
        let value = option.value.as_ref().map(value_of);
        options = chosen(method, (&declared, &options), (&option.name, value.as_ref())).or_at(option.at)?;
    }
    ranked(st, &options)?;
    Ok(options)
}

/// \[EXTENSION\] Checks that FULLTEXT.RANKING, if given, names a ranking
/// built in or registered (`Database::register_ranking`, RULES.md D87). It
/// is checked here because an ALTER INDEX changing it in place never
/// reaches the method before it commits.
///
/// # Errors
///
/// SQLCODE -103 if it names none.
fn ranked(st: &State, options: &[(String, Value)]) -> Result<()> {
    let Some((_, Value::Char(name))) = options.iter().find(|(n, _)| n == RANKING_OPTION) else { return Ok(()) };
    if st.rankings.named(name).is_some() {
        return Ok(());
    }
    let names: Vec<String> = (st.rankings.closure())().iter().map(|r| r.name().to_owned()).collect();
    Err(refused(&format!("{RANKING_OPTION} is one of {}, not {name}", names.join(", "))))
}
