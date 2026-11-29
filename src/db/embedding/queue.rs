//! \[EXTENSION\] The queue of embeddings after commit (the vector design's
//! R12.6), and the vectors of a model's older version made again (R12.5).
//!
//! What waits is found in the rows themselves, so it survives a crash
//! (RULES.md D103). A round runs as the job `turborel-embedding`, after a
//! commit that wrote and as the database opens. It reads only the tables
//! written since the last round. As the database opens, or a column the
//! queue fills is defined, it reads them all. Its own commits mark no
//! table.
//!
//! A round fills each column in slices, each in a transaction of the
//! owner of the table's schema. A slice takes the least `MOST_PRIMED`
//! distinct texts waiting past the last slice's, in the order of the text
//! column. It embeds them ahead, BATCH_SIZE at a time (R12.3). Then one
//! UPDATE sets the rows waiting whose texts are no greater than the last
//! of them, so the UPDATE asks the model for none. A round passes each
//! text once. A text the model gives no vector, as ON_ERROR = 'NULL'
//! leaves it, waits for the next round and does not hold this one.
//!
//! A slice that fails leaves its rows waiting and its table marked for the
//! next round. INFORMATION_SCHEMA.EMBEDDING_QUEUE shows its error.
//! `Database::wait_for_embeddings`, and a statement whose text begins with
//! the hint `/*+ VECTOR_WAIT_FRESH */`, run a round first, so what is read
//! is fresh.

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use super::super::{Database, Session, State};
use super::{delimited, model_named, written};
use crate::ast::{Literal, ValueExpression, ValueSpecification};
use crate::binder::qualify;
use crate::catalog::{Generation, PipelineDesc, QualifiedName, owner_of};
use crate::error::Result;
use crate::params::Params;
use crate::parser::Parser;
use crate::value::{DataType, Value};
use crate::vector::chunk::quote;
use crate::vector::embed::{BoundModel, EMBED_NAMES, MOST_PRIMED, QueueState, text_of};

/// The parameter of the last text of the slice before.
const PAST: &str = "QUEUE_PAST";
/// The parameter of the last text of this slice.
const LAST: &str = "QUEUE_LAST";
/// The hint that asks for a round first.
const WAIT_FRESH: &str = "VECTOR_WAIT_FRESH";
/// The label of a database's job and thread of the queue.
pub(in crate::db) const EMBEDDING: &str = "turborel-embedding";

/// One column the queue fills. It holds the table, the column, the model
/// it embeds by if known, its texts' column, and the condition and SET
/// clause of its UPDATE.
struct Work {
    table: QualifiedName,
    column: String,
    model: Option<Arc<BoundModel>>,
    text: Option<String>,
    waiting: String,
    set: String,
}

thread_local! {
    /// Whether this thread runs a round of the queue, whose commits mark
    /// no table for the next.
    static IN_ROUND: Cell<bool> = const { Cell::new(false) };
}

/// Whether this thread runs a round of the queue.
pub(in crate::db) fn in_round() -> bool {
    IN_ROUND.with(Cell::get)
}

/// The mark of a round on this thread. It is set as the mark is made and
/// cleared as it drops, so a round that ends early by an error leaves the
/// thread free to mark tables again.
struct InRound;

impl InRound {
    /// Marks this thread as running a round.
    fn enter() -> InRound {
        IN_ROUND.with(|r| r.set(true));
        InRound
    }
}

impl Drop for InRound {
    fn drop(&mut self) {
        IN_ROUND.with(|r| r.set(false));
    }
}

/// The job's work, a round of the queue.
///
/// # Errors
///
/// The first column's error. The others are shown by EMBEDDING_QUEUE.
pub(in crate::db) fn embedded(db: &Database) -> Result<Option<Duration>> {
    let st = db.snapshot()?;
    let _turn = st.embedders.round()?;
    let dirty = st.embedders.take_dirty()?;
    let _round = InRound::enter();
    let mut first = None;
    for work in st.queue_work().into_iter().filter(|w| dirty.holds(&w.table)) {
        let model = work.model.as_ref().map_or_else(String::new, |m| m.tag());
        let mut state = st.embedders.queue()?.into_iter().find(|s| of_work(s, &work));
        let state = state.get_or_insert_with(|| QueueState {
            schema: work.table.auth.clone(),
            table: work.table.ident.clone(),
            column: work.column.clone(),
            ..QueueState::default()
        });
        state.model = model;
        state.pending = 0;
        match round(db, &st, &work, state) {
            Ok(()) => state.error = None,
            Err(e) => {
                state.failed = state.failed.saturating_add(1);
                state.error = Some(e.msg.clone());
                st.embedders.mark(std::slice::from_ref(&work.table));
                first.get_or_insert(e);
            }
        }
        st.embedders.record(state.clone())?;
    }
    first.map_or(Ok(None), Err)
}

/// Whether `state` is the queue's state of the column of `work`.
fn of_work(state: &QueueState, work: &Work) -> bool {
    state.schema == work.table.auth && state.table == work.table.ident && state.column == work.column
}

/// The round of `work` run on the database `db`, whose definitions are
/// `st`, slice by slice, each in a transaction of its own. The texts it
/// finds and the rows it embeds are counted in `state`.
fn round(db: &Database, st: &State, work: &Work, state: &mut QueueState) -> Result<()> {
    let mut past = None;
    loop {
        let session = db.session(owner_of(&*st.catalog, &work.table.auth));
        let ran = slice(&session, work, past.take(), &mut state.pending);
        if let Some(model) = &work.model {
            model.unprime();
        }
        let rows = u64::try_from(session.rows_affected()).unwrap_or(0);
        let last = match ran {
            Ok(done) => {
                session.commit()?;
                done
            }
            Err(e) => {
                session.rollback()?;
                return Err(e);
            }
        };
        state.embedded = state.embedded.saturating_add(rows);
        match last {
            Some(last) => past = Some(last),
            None => return Ok(()),
        }
    }
}

/// One slice of `round`, in the transaction of `session`, of the texts
/// past `past` if a slice came before. The distinct texts it finds are
/// counted in `found`. It gives the last of them if there may be more.
fn slice(session: &Session, work: &Work, past: Option<Value>, found: &mut u64) -> Result<Option<Value>> {
    let table = written(&work.table);
    let (Some(model), Some(text)) = (&work.model, &work.text) else {
        session.run(&format!("UPDATE {table} SET {} WHERE {}", work.set, work.waiting))?;
        return Ok(None);
    };
    let mut params = Params::new();
    let mut waiting = work.waiting.clone();
    if let Some(v) = past.and_then(typed) {
        waiting = format!("{waiting} AND {text} > {PAST}");
        params = params.declare(PAST, v.0, v.1);
    }
    let sql = format!("SELECT DISTINCT {text} FROM {table} WHERE {waiting} ORDER BY 1 FETCH FIRST {MOST_PRIMED} ROWS ONLY");
    let mut cursor = session.open_cursor_with(&sql, &params)?;
    let (mut values, mut texts) = (Vec::new(), Vec::new());
    while let Some(row) = cursor.fetch()? {
        texts.extend(row.first().map(text_of).transpose()?.flatten());
        values.extend(row.into_iter().next());
    }
    drop(cursor);
    let Some(last) = values.pop() else { return Ok(None) };
    *found = found.saturating_add(u64::try_from(texts.len()).unwrap_or(0));
    model.prime(&texts)?;
    // A text that is not a character string, such as a large object, is
    // embedded in one slice.
    let Some((data_type, last)) = typed(last) else {
        session.execute(&format!("UPDATE {table} SET {} WHERE {waiting}", work.set), &mut params)?;
        return Ok(None);
    };
    params = params.declare(LAST, data_type, last.clone());
    session.execute(&format!("UPDATE {table} SET {} WHERE {waiting} AND {text} <= {LAST}", work.set), &mut params)?;
    Ok((texts.len() >= MOST_PRIMED).then_some(last))
}

/// The text `v` with the type a parameter of it is declared of, if it is
/// a character string.
fn typed(v: Value) -> Option<(DataType, Value)> {
    let Value::Char(s) = &v else { return None };
    let length = u32::try_from(s.chars().count()).unwrap_or(u32::MAX).max(1);
    Some((DataType::varying(length), v))
}

impl State {
    /// Whether the queue fills a column.
    pub(in crate::db) fn queue_due(&self) -> bool {
        !self.queue_work().is_empty()
    }

    /// What the queue fills. That is each pipeline of MODE ASYNC or of a
    /// version column, and each generated column of ASYNC.
    fn queue_work(&self) -> Vec<Work> {
        let mut all: Vec<Work> = self.catalog.embeddings().pipelines.iter().filter_map(|p| self.pipeline_work(p)).collect();
        for t in self.catalog.tables() {
            for c in &t.columns {
                if let Some(g) = c.generation().filter(|g| g.asynchronous) {
                    all.push(self.column_work(&t.name, (&c.name, g), t));
                }
            }
        }
        all
    }

    /// The work of pipeline `p`, if the queue fills it.
    fn pipeline_work(&self, p: &PipelineDesc) -> Option<Work> {
        let (text, embedding) = (p.chunk_text_column()?, p.embedding_column()?);
        if !p.asynchronous && p.version_column().is_none() {
            return None;
        }
        let model = self.model_desc(&p.model).and_then(|d| self.embedders.bind(&d)).ok();
        let call = format!("EMBED({}, {})", quote(&written(&p.model)), delimited(text));
        let mut waiting = format!("{} IS NULL", delimited(embedding));
        let mut set = format!("{} = {call}", delimited(embedding));
        if let (Some(version), Some(m)) = (p.version_column(), &model) {
            let (version, tag) = (delimited(version), quote(&m.tag()));
            waiting = if p.asynchronous {
                format!("({waiting} OR {version} IS NULL OR {version} <> {tag})")
            } else {
                format!("({version} IS NULL OR {version} <> {tag})")
            };
            set = format!("{set}, {version} = {tag}");
        }
        let waiting = format!("{waiting} AND {} IS NOT NULL", delimited(text));
        Some(Work { table: p.target.clone(), column: embedding.to_owned(), model, text: Some(delimited(text)), waiting, set })
    }

    /// The work of the generated column `column` of ASYNC, of generation
    /// `g`, of `table`. Its rows wait while null and the columns it reads
    /// are not.
    fn column_work(&self, table: &QualifiedName, (column, g): (&str, &Generation), desc: &crate::catalog::TableDesc) -> Work {
        let mut waiting = vec![format!("{} IS NULL", delimited(column))];
        let at = desc.columns.iter().position(|c| c.name == column).unwrap_or(0);
        if let Ok((e, _)) = crate::binder::bind_generation(self, desc, (at, g)) {
            let mut used = Vec::new();
            crate::logical::expr_columns(&e, &mut used);
            used.sort_unstable();
            used.dedup();
            waiting.extend(used.iter().filter_map(|&u| desc.columns.get(u)).map(|c| format!("{} IS NOT NULL", delimited(&c.name))));
        }
        let (model, text) = self.embedded_by(g).map_or((None, None), |(m, t)| (Some(m), Some(t)));
        Work {
            table: table.clone(),
            column: column.to_owned(),
            model,
            text,
            waiting: waiting.join(" AND "),
            set: format!("{} = DEFAULT", delimited(column)),
        }
    }

    /// The model of the catalog and the column of texts of generation `g`,
    /// if it is EMBED of a model named by a literal and of a column.
    fn embedded_by(&self, g: &Generation) -> Option<(Arc<BoundModel>, String)> {
        let ValueExpression::Call { schema: None, name, args, .. } = Parser::for_stored(&g.text).ok()?.generation_expression().ok()? else {
            return None;
        };
        let [ValueExpression::Value(ValueSpecification::Literal(Literal::Character(m))), ValueExpression::Column(c)] = args.as_slice()
        else {
            return None;
        };
        if !EMBED_NAMES.contains(&name.as_str()) || c.qualifier.is_some() {
            return None;
        }
        let desc = self.model_desc(&qualify(&model_named(m)?, &g.names)).ok()?;
        Some((self.embedders.bind(&desc).ok()?, delimited(&c.column)))
    }
}

impl Session {
    /// A round of the queue run first, if `sql` begins with the hint
    /// `/*+ VECTOR_WAIT_FRESH */` and the session has no transaction open,
    /// whose locks the round would wait for.
    ///
    /// # Errors
    ///
    /// As `Database::wait_for_embeddings`.
    pub(in crate::db) fn wait_if_hinted(&self, sql: &str) -> Result<()> {
        if self.transaction().is_some() || !crate::lexer::hinted(sql, WAIT_FRESH) {
            return Ok(());
        }
        self.db.wait_for_embeddings()
    }
}

impl Database {
    /// \[EXTENSION\] Runs a round of the queue of embeddings after commit
    /// now (R12.6). Each vector waiting is given, so what is read after is
    /// fresh, as `/*+ VECTOR_WAIT_FRESH */` asks.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed; the first column's error.
    pub fn wait_for_embeddings(&self) -> Result<()> {
        embedded(self).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{Code, SqlError};

    /// A round's work that fails after the mark is made. It notes in
    /// `marked` whether the thread was marked while it ran.
    fn failing_round(marked: &mut bool) -> Result<()> {
        let _round = InRound::enter();
        *marked = in_round();
        let failed: Result<()> = Err(SqlError::new(Code::Api, "[DESIGN] the round failed"));
        failed?;
        Ok(())
    }

    /// Verifies: [EXTENSION] RULES.md D103. A regression test. A round
    /// that ends early by an error clears the thread's mark, so later
    /// commits on the thread mark their tables for the next round. The
    /// mark stayed set before the fix.
    #[test]
    fn a_round_ended_by_an_error_leaves_the_thread_unmarked() {
        let mut marked = false;
        assert!(failing_round(&mut marked).is_err());
        assert!(marked);
        assert!(!in_round());
    }
}
