//! \[EXTENSION\] (RULES.md D3774) The rows of other ranges a join probes
//! by their primary keys. The keys a batch of a join's outer rows probe
//! are sent to the ranges holding them, each range's in one message of as
//! many keys as its batch lets grow (`settings/cluster.rs`), every range
//! asked before any answer is read, so each range finds its rows while
//! the others find theirs. A query of a distributed database ships the
//! keys of one operand to the site of the other and has its matching rows
//! sent back, as the semi-join of Bernstein and Chiu ["Using Semi-Joins to
//! Solve Relational Queries", JACM 28(1), 1981] reduces an operand to the
//! rows the join keeps before they travel. A range holding a key no longer
//! answers away, as it does a write, and the key is sent on where the node
//! now learns it goes.

use std::collections::BTreeMap;
use std::mem;

use super::branches::{Spanned, lost};
use super::link::Ranging;
use super::map::FORWARDS;
use super::queued::{Route, nowhere, route};
use super::remote::{INSERTED, remote};
use super::wire::{Message, RowsOut};
use crate::catalog::QualifiedName;
use crate::error::{Code, Result, SqlError};
use crate::storage::{Row, located, row_id_of};

/// A key asked: its bytes in the keyspace and its primary key's values.
pub type Asked = (Vec<u8>, Row);

impl Spanned {
    /// \[EXTENSION\] The rows of `table` whose primary keys are `keys`, on
    /// the ranges holding them, each followed by an id naming its branch
    /// and the row there, every change queued sent first.
    ///
    /// # Errors
    ///
    /// The error a branch answers with. SQLCODE -919 if a link is lost.
    /// SQLSTATE 08T03 if a key is held here, no range is known toward it,
    /// or the ranges sent it on more than `FORWARDS` times.
    pub(crate) fn got(&mut self, ranging: &Ranging, table: &QualifiedName, keys: Vec<Asked>) -> Result<Vec<Row>> {
        self.flush(ranging)?;
        let (mut todo, mut out, mut rounds) = (keys, Vec::new(), 0_usize);
        while !todo.is_empty() {
            rounds = rounds.saturating_add(1);
            if rounds > FORWARDS {
                return Err(nowhere());
            }
            let mut by_range: BTreeMap<u64, Vec<Asked>> = BTreeMap::new();
            for (key, values) in mem::take(&mut todo) {
                let Route::Range(range) = route(ranging, &key)? else { return Err(nowhere()) };
                by_range.entry(range).or_default().push((key, values));
            }
            let mut chunks: Vec<(u64, Vec<Vec<Asked>>)> = by_range.into_iter().map(|(r, keys)| (r, self.chunked(keys))).collect();
            // A chunk of each range at once, until every chunk is asked.
            while chunks.iter().any(|(_, c)| !c.is_empty()) {
                let asked: Vec<(u64, Vec<Asked>)> = chunks.iter_mut().filter_map(|(r, c)| c.pop().map(|chunk| (*r, chunk))).collect();
                self.asked_once(ranging, table, asked, (&mut out, &mut todo))?;
            }
        }
        Ok(out)
    }

    /// `keys` cut into chunks as large as its batch lets grow.
    fn chunked(&self, keys: Vec<Asked>) -> Vec<Vec<Asked>> {
        let (mut chunks, mut chunk, mut size) = (Vec::new(), Vec::new(), RowsOut::default());
        for asked in keys {
            size.push(&asked.1);
            chunk.push(asked);
            let (bytes, count) = size.size();
            if bytes >= self.batch.bytes || count >= self.batch.changes {
                chunks.push(mem::take(&mut chunk));
                size = RowsOut::default();
            }
        }
        if !chunk.is_empty() {
            chunks.push(chunk);
        }
        chunks
    }

    /// Asks each range of `asked` its chunk of keys at once, adds the rows
    /// they found to `out` and the keys a range said it does not hold to
    /// `todo`. Every answer is read before an error is given, so each link
    /// stays in step.
    fn asked_once(
        &mut self,
        ranging: &Ranging,
        table: &QualifiedName,
        asked: Vec<(u64, Vec<Asked>)>,
        (out, todo): (&mut Vec<Row>, &mut Vec<Asked>),
    ) -> Result<()> {
        let types = self.types.clone();
        let (mut sent, mut failed) = (Vec::new(), None);
        for (range, keys) in asked {
            let message = Message::Get(table.clone(), keys.iter().map(|(_, values)| values.clone()).collect()).encode();
            match self.branch(range).and_then(|branch| branch.mark().and_then(|()| branch.link.send(message))) {
                Ok(()) => sent.push((range, keys)),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        for (range, keys) in sent {
            let branch = self.branches.get(&range).ok_or_else(|| lost("a branch opened is gone"))?;
            match branch.answer(&types) {
                Ok(answered) => match answered.last {
                    Message::Done(_) => {
                        for mut row in answered.rows {
                            named(&mut row, branch.index)?;
                            out.push(row);
                        }
                    }
                    Message::Away(below, above, held) => {
                        ranging.learn(range, held);
                        ranging.learn_next(range, (below, above));
                        todo.extend(keys);
                    }
                    other => {
                        failed.get_or_insert_with(|| lost(&format!("a branch answered a get with {other:?}")));
                    }
                },
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        failed.map_or(Ok(()), Err)
    }
}

/// Gives `row`, its id last, the id naming the branch opened `branch`th
/// and the row there.
///
/// # Errors
///
/// SQLCODE -910 if its id is past 2 to the 54th, or is none.
pub(crate) fn named(row: &mut Row, branch: usize) -> Result<()> {
    let id = row.last().map(row_id_of).transpose()?.flatten();
    let Some(id) = id.filter(|id| *id < INSERTED) else {
        return Err(SqlError::new(Code::Api, "[EXTENSION] RULES.md D3775: a row of another range came with no id below 2^54"));
    };
    if let Some(last) = row.last_mut() {
        *last = located(remote(branch, id)?);
    }
    Ok(())
}
