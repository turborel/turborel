//! \[EXTENSION\] A journal served by a host plug-in (kind 33, RULES.md
//! D272). Each write is one call, and a record is taken as durable only
//! once SYNC or FLUSH names it. The bridge keeps the records persisted and
//! not yet named, in order. A program naming one it was not given, or out
//! of the order they were persisted, breaks the protocol and the replica
//! stops. So no record is acknowledged that the journal was not given, and
//! a program that ends mid-write acknowledges none.
//!
//! \[DESIGN\] It keeps a delivered position as the file journal does
//! (RULES.md D1413, D4146). DELIVERED writes it, and it is durable once a
//! SYNC, FLUSH or STATE after it has answered, so its database is given
//! the records through it only then (`Journal::delivered_durable`, D4140).
//! OPEN answers the last made so. A program asked synchronously, it needs
//! no sync in flight.

use std::collections::VecDeque;

use turborel::bytes::Put;
use turborel::error::Result;
use turborel::plugin::errors::violation;
use turborel::plugin::payload::replication::{
    JOURNAL_DELIVERED, JOURNAL_FLUSH, JOURNAL_MARK, JOURNAL_OPEN, JOURNAL_PERSIST, JOURNAL_RETAIN, JOURNAL_STATE, JOURNAL_SYNC,
    JOURNAL_TRUNCATE, held, positions, put_mark,
};

use super::convert::{configuration_to, recovered_from};
use super::{Pipe, Stopping};
use crate::{Journal, Lsn, Mark, Recovered};

/// \[EXTENSION\] A host plug-in's journal.
pub struct PluginJournal {
    pipe: Stopping,
    durable: bool,
    /// The records persisted and not yet named durable, in order.
    waiting: VecDeque<u64>,
    /// \[DESIGN\] The delivered position written, and the one a SYNC,
    /// FLUSH or STATE answered since made durable (RULES.md D4146).
    delivered: (Lsn, Lsn),
}

impl PluginJournal {
    /// The journal over `pipe`, opened, and what it holds.
    ///
    /// # Errors
    ///
    /// The pipe's.
    pub fn open(pipe: Box<dyn Pipe>) -> Result<(PluginJournal, Recovered)> {
        let pipe = Stopping::new(pipe, "journal");
        let got = pipe.ask(JOURNAL_OPEN, Vec::new(), held)?;
        let durable = got.durable;
        let recovered = recovered_from(got);
        let delivered = (recovered.delivered, recovered.delivered);
        Ok((PluginJournal { pipe, durable, waiting: VecDeque::new(), delivered }, recovered))
    }

    /// A write, operation `op` of `payload`, answered by nothing.
    fn write(&self, op: u8, payload: Vec<u8>) -> Result<()> {
        self.pipe.ask(op, payload, |_| Ok(()))
    }

    /// The positions `op` names durable, each checked against those
    /// persisted and waiting, in order.
    fn named(&mut self, op: u8) -> Result<Vec<Lsn>> {
        let named = self.pipe.ask(op, Vec::new(), positions)?;
        for &at in &named {
            if self.waiting.front() != Some(&at) {
                let why = format!("its journal named record {at} durable, which was not the next persisted, {:?}", self.waiting.front());
                return Err(self.pipe.fail(&violation(&why)));
            }
            self.waiting.pop_front();
        }
        self.delivered.1 = self.delivered.0;
        Ok(named.into_iter().map(Lsn).collect())
    }
}

impl Journal for PluginJournal {
    fn durable(&self) -> bool {
        self.durable
    }

    fn persist(&mut self, at: Lsn, record: &[u8]) -> Result<()> {
        let mut payload = Vec::new();
        payload.put_u64(at.0);
        payload.put_bytes(record);
        self.write(JOURNAL_PERSIST, payload)?;
        self.waiting.push_back(at.0);
        Ok(())
    }

    fn truncate(&mut self, after: Lsn) -> Result<()> {
        let mut payload = Vec::new();
        payload.put_u64(after.0);
        // Each record persisted is named once, removed or not, as the
        // journal's contract answers each `Persist` with one `Persisted`.
        self.write(JOURNAL_TRUNCATE, payload)
    }

    fn retain(&mut self, through: Lsn) -> Result<()> {
        let mut payload = Vec::new();
        payload.put_u64(through.0);
        self.write(JOURNAL_RETAIN, payload)
    }

    fn mark(&mut self, at: Lsn, mark: &Mark) -> Result<()> {
        let mut payload = Vec::new();
        payload.put_u64(at.0);
        put_mark(&mut payload, mark.epoch, &configuration_to(&mark.configuration));
        self.write(JOURNAL_MARK, payload)
    }

    fn persist_state(&mut self, state: &[u8]) -> Result<()> {
        let mut payload = Vec::new();
        payload.put_bytes(state);
        self.write(JOURNAL_STATE, payload)?;
        self.delivered.1 = self.delivered.0;
        Ok(())
    }

    fn sync(&mut self) -> Result<Vec<Lsn>> {
        self.named(JOURNAL_SYNC)
    }

    fn flush(&mut self) -> Result<Vec<Lsn>> {
        self.named(JOURNAL_FLUSH)
    }

    fn delivered(&mut self, through: Lsn) -> Result<()> {
        let mut payload = Vec::new();
        payload.put_u64(through.0);
        self.write(JOURNAL_DELIVERED, payload)?;
        self.delivered.0 = self.delivered.0.max(through);
        Ok(())
    }

    fn delivered_durable(&self) -> Option<Lsn> {
        Some(self.delivered.1)
    }
}
