//! \[EXTENSION\] (RULES.md D3787) Sequence generators of a spanning
//! database. A generator's counter lives on one range, the one holding
//! its tag's key, so no two ranges give one value. An identity column's
//! generator, named as its table, takes its table's span tag, so it lives
//! where the table's least keys do. Another generator's tag is the XXH3
//! of its name's parts, the same on every range, which spreads the
//! generators of a database over its ranges.
//!
//! NEXT VALUE FOR on another range asks the generator's range for a block
//! of values over a range link of its own, and keeps them for the
//! statements of its node, as a block reserved in the log is kept
//! (`counters.rs`). A block doubles with each one asked, up to
//! `MOST_ASKED`, so a long run of draws asks rarely. A generator is
//! outside every transaction [ISO/IEC 9075-2:2023 §4.29.1], so the link
//! is no branch's. Values kept when a node stops are skipped, never given
//! twice, and values of two nodes interleave, as the standard asks only
//! that each value be given once [§9.35 GR3].

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use crate::catalog::{QualifiedName, SequenceDesc};
use crate::db::{Database, State, api};
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::xxh3_64;
use crate::span::branches::LOOK;
use crate::span::keys::table_start;
use crate::span::map::FORWARDS;
use crate::span::queued::{Route, nowhere, route};
use crate::span::wire::Message;
use crate::storage::Row;
use crate::sync::lock;
use crate::value::{Decimal, Value};

/// \[DESIGN\] The values the first block asked of another range holds, as
/// the first block a counter reserves in the log does (`counters.rs`).
const FIRST_ASKED: u64 = 32;
/// \[DESIGN\] The values a block asked holds at most, as one reserved in
/// the log does, so as many may be skipped as a node stops.
const MOST_ASKED: u64 = 1024;

/// A generator by name and epoch.
type Generator = (QualifiedName, u64);

/// \[EXTENSION\] The values of generators of other ranges a node keeps,
/// by name and epoch, and the size of the next block it asks of each.
#[derive(Debug, Default)]
pub(crate) struct Kept {
    held: Mutex<HashMap<Generator, (VecDeque<i128>, u64)>>,
}

impl Kept {
    /// The next value kept of `seq`, if one is.
    fn take(&self, seq: &SequenceDesc) -> Result<Option<i128>> {
        let mut held = lock(&self.held)?;
        Ok(held.get_mut(&(seq.name.clone(), seq.epoch)).and_then(|(values, _)| values.pop_front()))
    }

    /// The values the next block asked of `seq` holds, doubled for the one
    /// after.
    fn block(&self, seq: &SequenceDesc) -> Result<u64> {
        let mut held = lock(&self.held)?;
        let (_, next) = held.entry((seq.name.clone(), seq.epoch)).or_insert_with(|| (VecDeque::new(), FIRST_ASKED));
        let block = *next;
        *next = block.saturating_mul(2).min(MOST_ASKED);
        Ok(block)
    }

    /// Keeps `values` of `seq` after those kept.
    fn keep(&self, seq: &SequenceDesc, values: impl Iterator<Item = i128>) -> Result<()> {
        let mut held = lock(&self.held)?;
        held.entry((seq.name.clone(), seq.epoch)).or_insert_with(|| (VecDeque::new(), FIRST_ASKED)).0.extend(values);
        Ok(())
    }
}

/// \[EXTENSION\] The key whose range holds the counter of `seq`: its
/// table's least key for an identity column's, none if that table spans
/// no ranges, else the key of the XXH3 of its name's parts.
pub(crate) fn home_key(st: &State, seq: &SequenceDesc) -> Option<Vec<u8>> {
    if let Some(table) = st.catalog.table(&seq.name) {
        return (table.span != 0).then(|| table_start(table.span));
    }
    let parts = [seq.name.auth.as_bytes(), &[0], seq.name.ident.as_bytes()].concat();
    Some(table_start(xxh3_64(&parts)))
}

impl State {
    /// \[EXTENSION\] The next value of `seq` if its counter lives on
    /// another range: one kept, else the first of a block asked of that
    /// range. None if its counter is this range's.
    ///
    /// # Errors
    ///
    /// The error the range answers with, as SQLSTATE 2200H for a
    /// generator exhausted. SQLCODE -919 if no link to it can be had.
    pub(super) fn next_elsewhere(&self, seq: &SequenceDesc) -> Result<Option<Value>> {
        let ranging = self.jobs.ranging();
        let Some(own) = ranging.bounds() else { return Ok(None) };
        let Some(key) = home_key(self, seq).filter(|key| !own.holds(key)) else { return Ok(None) };
        if let Some(value) = self.sequences.kept.take(seq)? {
            return Ok(Some(exact(value)));
        }
        let count = self.sequences.kept.block(seq)?;
        let mut values = self.asked(&key, &seq.name, count)?.into_iter();
        let first = values.next().ok_or_else(|| api("[EXTENSION] RULES.md D3787: a range gave no value of a sequence generator"))?;
        self.sequences.kept.keep(seq, values)?;
        Ok(Some(exact(first)))
    }

    /// The `count` values of the generator `name` the range holding `key`
    /// gives, asked over a link of their own, sent on as the ranges say
    /// where the key now lies, at most `FORWARDS` times.
    fn asked(&self, key: &[u8], name: &QualifiedName, count: u64) -> Result<Vec<i128>> {
        let ranging = self.jobs.ranging();
        let ranger = ranging.get().ok_or_else(nowhere)?;
        for _ in 0..=FORWARDS {
            let Route::Range(range) = route(ranging, key)? else { return Err(nowhere()) };
            let link = ranger.open(range)?;
            link.send(Message::Next(name.clone(), count).encode())?;
            let mut values = Vec::new();
            loop {
                let Some(bytes) = link.recv(LOOK)? else { continue };
                match Message::decode(&bytes, &self.types)? {
                    Message::Rows(rows) => values.extend(rows.into_iter().flatten()),
                    Message::Done(_) => return values.iter().map(integer).collect(),
                    Message::Away(below, above, held) => {
                        ranging.learn(range, held);
                        ranging.learn_next(range, (below, above));
                        break;
                    }
                    Message::Failed(e) => return Err(e),
                    other @ (Message::Open(_)
                    | Message::Scan(_)
                    | Message::Get(..)
                    | Message::Write(..)
                    | Message::Mark
                    | Message::Undo
                    | Message::Prepare(..)
                    | Message::Commit(_)
                    | Message::Abort
                    | Message::Fetch(..)
                    | Message::Savepoints(_)
                    | Message::RollbackTo(_)
                    | Message::Outcome(..)
                    | Message::AskPrepared(..)
                    | Message::AskLearned(_)
                    | Message::Refused
                    | Message::Define(_)
                    | Message::Match(_)
                    | Message::Next(..)
                    | Message::Hand(_)
                    | Message::Handed(_)
                    | Message::Opened
                    | Message::Prepared(_)
                    | Message::Decided(_)
                    | Message::Defined(..)) => return Err(unasked(&other)),
                }
            }
        }
        Err(nowhere())
    }
}

/// The error of an answer to NEXT that is none of its own.
fn unasked(other: &Message) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3787: a range answered NEXT with {other:?}"))
}

impl Database {
    /// \[EXTENSION\] (RULES.md D3787) What this range answers a node asking
    /// `count` values of the generator `name`, at most `MOST_ASKED`: a row
    /// of them and their count, or away if its counter is not this range's.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such generator; as NEXT VALUE FOR.
    pub(crate) fn sequence_block(&self, name: &QualifiedName, count: u64) -> Result<Vec<Message>> {
        let st = self.snapshot()?;
        let seq = generator_named(&st, name)?;
        if let (Some(bounds), Some(key)) = (st.jobs.ranging().bounds(), home_key(&st, &seq))
            && !bounds.holds(&key)
        {
            return Ok(vec![Message::Away(bounds.below, bounds.above, bounds.keys.clone())]);
        }
        let values: Row = (0..count.clamp(1, MOST_ASKED)).map(|_| st.next_value(&seq)).collect::<Result<_>>()?;
        let given = u64::try_from(values.len()).unwrap_or(u64::MAX);
        Ok(vec![Message::Rows(vec![values]), Message::Done(given)])
    }
}

/// The generator `name`: a sequence generator of that name, else the
/// generator of the identity column of the table of that name.
fn generator_named(st: &State, name: &QualifiedName) -> Result<SequenceDesc> {
    if let Some(seq) = st.catalog.sequence(name) {
        return Ok(seq.clone());
    }
    let identity = st.catalog.table(name).and_then(|t| t.columns.iter().find_map(|c| c.sequence().filter(|s| s.name == *name)));
    identity
        .cloned()
        .ok_or_else(|| SqlError::new(Code::SyntaxRule, format!("[EXTENSION] RULES.md D3787: no sequence generator {name} on this range")))
}

/// The value of an exact numeric `n`.
fn exact(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// The integer `value` holds.
fn integer(value: &Value) -> Result<i128> {
    let Value::Exact(Decimal { units, scale: 0 }) = value else {
        return Err(api(format!("[EXTENSION] RULES.md D3787: a range gave {value:?} as a value of a sequence generator")));
    };
    Ok(*units)
}
