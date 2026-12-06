//! \[EXTENSION\] An append whose answer was lost, settled before the
//! database is told (RULES.md D3115). The request may have reached the
//! primary, which took the records, so the append is neither failed nor
//! done. A database told it failed rolls the transaction back, while a
//! commit record the group took commits it for every node that reads the
//! log. So the writer fences the append first, by a claim of its own if the
//! claim in force is still its, as no record of an earlier claim is taken
//! after a later one is. It then reads the log through that claim, and the
//! append is done at the positions where its records stand, or failed if
//! they stand nowhere. An append that cannot be fenced or read through
//! within the client's wait is in doubt. It is told done, and every sync
//! through it fails in doubt until the writer claims again, so the
//! database refuses changes and its commit is answered in doubt.
//!
//! A sync of records appended in a view that ended is settled so too
//! (RULES.md D3102). The primary of a later view cannot tell whether the
//! record at a position is the writer's, as a view change keeps the
//! records a quorum held and lets go the rest [VRR §4.2], and the next
//! primary appends after the log it took over. But a fence's claim, once
//! committed, fixes the log before it, as a committed record survives
//! every later view change [VRR §4.2]. So each record stands at its
//! position in the log read through the fence, committed, or never will.

use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_replication::Lsn;

use super::super::client::Read;
use super::super::clock::passed;
use super::super::follow;
use super::ServiceLog;

/// The bytes asked for at each read of the log looked through.
const LOOK_BYTES: u32 = 1 << 20;

impl ServiceLog {
    /// Settles the append of `records`, asked once the log ended at
    /// `from`, whose answer was lost as `lost` tells. Gives their positions
    /// if the group took them, every one committed.
    ///
    /// # Errors
    ///
    /// `lost` if the group took none of them. If the append could not be
    /// fenced, or the log read through the fence, within the client's
    /// wait, it is in doubt. It is then told done at the positions from
    /// `from`, and every sync through them fails in doubt until it is
    /// claimed again, so the database refuses changes rather than roll
    /// back a transaction the log may commit.
    pub(super) fn settled(&self, from: Lsn, records: &[Vec<u8>], lost: SqlError) -> Result<Vec<Lsn>> {
        match self.looked(from, records) {
            Ok(Some(positions)) => Ok(positions),
            Ok(None) => Err(lost),
            Err(_) => {
                let _first =
                    self.doubt.compare_exchange(0, from.0, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Acquire);
                let count = u64::try_from(records.len()).unwrap_or(u64::MAX);
                Ok((from.0..from.0.saturating_add(count)).map(Lsn).collect())
            }
        }
    }

    /// Fails a sync through `through` if an append before it is in doubt.
    ///
    /// # Errors
    ///
    /// SQLCODE -919, SQLSTATE 08006, if it is.
    pub(super) fn settles(&self, through: Lsn) -> Result<()> {
        let doubt = self.doubt.load(std::sync::atomic::Ordering::Acquire);
        if doubt == 0 || through.0 < doubt {
            return Ok(());
        }
        let why = format!(
            "[EXTENSION] RULES.md D3115: an append's answer was lost and could not be settled, so every record from position {doubt} is in doubt"
        );
        Err(SqlError::new(Code::Connection, why).with_state(SqlState::CONNECTION_FAILURE))
    }

    /// Settles the records appended in view `view` through `through` and
    /// not yet known committed, whose sync the primary of a later view
    /// refused. Gives the fence through which the log was read if every
    /// one stands at its position there, so each is committed, and none
    /// if any does not, so the sync stays in doubt.
    ///
    /// # Errors
    ///
    /// As `fence` or `LogClient::read`, if they do not answer within the
    /// client's wait.
    pub(super) fn view_settled(&self, view: u64, through: Lsn) -> Result<Option<Lsn>> {
        let mut own = Vec::new();
        {
            let held = self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let unsynced = self.unsynced.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for (at, &(of, done)) in unsynced.records.range(..=through) {
                if of != view || done {
                    continue;
                }
                let Some((_, bytes)) = held.get(at) else { return Ok(None) };
                own.push((*at, bytes.clone()));
            }
        }
        let Some(&(from, _)) = own.first() else { return Ok(None) };
        let (fence, log) = self.fenced_log(from)?;
        Ok(standing(&log, &own).then_some(fence))
    }

    /// Fences the append of `records`, asked once the log ended at
    /// `from`, and reads the log through the fence, giving their positions
    /// if the group took them.
    ///
    /// # Errors
    ///
    /// As `fenced_log`.
    fn looked(&self, from: Lsn, records: &[Vec<u8>]) -> Result<Option<Vec<Lsn>>> {
        let (_, log) = self.fenced_log(from)?;
        let Some(positions) = found(&log, records) else { return Ok(None) };
        let mut unsynced = self.unsynced.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for at in &positions {
            unsynced.records.insert(*at, (0, true));
        }
        drop(unsynced);
        Ok(Some(positions))
    }

    /// Fences every append of the writer's claim, and reads the log from
    /// `from` through the fence, all of it committed. Gives the fence and
    /// the records read.
    ///
    /// # Errors
    ///
    /// As `fence` or `LogClient::read`, if they do not answer within the
    /// client's wait.
    fn fenced_log(&self, from: Lsn) -> Result<Read> {
        let (clock, wait, tick) = self.client.timing();
        let began = clock.now();
        let fence = loop {
            let fenced = self.fence();
            if fenced.is_ok() || passed(clock, began, wait) {
                break fenced?;
            }
            clock.sleep(tick);
        };
        let mut log = Vec::new();
        let reading = |next: Lsn| self.client.read(next, LOOK_BYTES);
        let keep = |read: Vec<(Lsn, Vec<u8>)>| {
            log.extend(read);
            Ok(())
        };
        follow::caught_up((fence, from), (clock, wait, tick), reading, keep)?;
        self.committed_through(fence);
        Ok((fence, log))
    }

    /// The position of a committed claim after which no append of its
    /// writer's earlier claim is taken. That is the claim in force if
    /// another writer's is later than its own, or else a claim of its own
    /// taken again, which fences its earlier one.
    fn fence(&self) -> Result<Lsn> {
        let status = self.client.status()?;
        let nonce = self.nonce.load(std::sync::atomic::Ordering::Acquire);
        if status.nonce != nonce && status.epoch > self.epoch() {
            return Ok(Lsn(status.epoch));
        }
        let address = self.address.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let epoch = self.client.claim(nonce, &address)?;
        self.epoch.store(epoch, std::sync::atomic::Ordering::Release);
        Ok(Lsn(epoch))
    }
}

/// The positions in `log` where `records` stand one after another, if
/// they do.
fn found(log: &[(Lsn, Vec<u8>)], records: &[Vec<u8>]) -> Option<Vec<Lsn>> {
    let first = records.first()?;
    let start = log.iter().position(|(_, bytes)| bytes == first)?;
    let window = log.get(start..start.checked_add(records.len())?)?;
    window.iter().zip(records).all(|((_, bytes), record)| bytes == record).then(|| window.iter().map(|&(at, _)| at).collect())
}

/// Whether each of `own`, a position and the bytes appended there, stands
/// at its position in `log`, read in order of position.
fn standing(log: &[(Lsn, Vec<u8>)], own: &[(Lsn, Vec<u8>)]) -> bool {
    own.iter().all(|(at, bytes)| log.binary_search_by_key(at, |&(p, _)| p).is_ok_and(|i| log.get(i).is_some_and(|(_, b)| b == bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record at `at` holding `bytes`.
    fn at(at: u64, bytes: &[u8]) -> (Lsn, Vec<u8>) {
        (Lsn(at), bytes.to_vec())
    }

    /// Verifies: [EXTENSION] RULES.md D3115. Records found one after another
    /// in the log read through the fence give their positions, and records
    /// found apart or not at all give none.
    #[test]
    fn records_are_found_only_where_they_stand_together() {
        let log = vec![at(4_u64, b"a"), at(5_u64, b"b"), at(6_u64, b"c"), at(7_u64, b"claim")];
        assert_eq!(found(&log, &[b"b".to_vec(), b"c".to_vec()]), Some(vec![Lsn(5_u64), Lsn(6_u64)]));
        assert_eq!(found(&log, &[b"a".to_vec(), b"c".to_vec()]), None);
        assert_eq!(found(&log, &[b"d".to_vec()]), None);
        assert_eq!(found(&log, &[b"claim".to_vec(), b"after".to_vec()]), None);
    }

    /// Verifies: [EXTENSION] RULES.md D3102. Records of a view that ended
    /// stand only where each is at its own position with its own bytes:
    /// another's record there, or none, leaves them in doubt.
    #[test]
    fn records_of_an_ended_view_stand_only_at_their_positions() {
        let log = vec![at(4_u64, b"a"), at(5_u64, b"b"), at(7_u64, b"claim")];
        assert!(standing(&log, &[at(4_u64, b"a"), at(5_u64, b"b")]));
        assert!(!standing(&log, &[at(5_u64, b"x")]), "another's record there");
        assert!(!standing(&log, &[at(6_u64, b"b")]), "none there");
        assert!(!standing(&log, &[at(4_u64, b"a"), at(8_u64, b"c")]), "one past the fence");
    }
}
