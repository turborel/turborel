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

use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_replication::Lsn;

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

    /// Fences the append of `records`, asked once the log ended at
    /// `from`, and reads the log through the fence, giving their positions
    /// if the group took them.
    ///
    /// # Errors
    ///
    /// As `fence` or `LogClient::read`, if they do not answer within the
    /// client's wait.
    fn looked(&self, from: Lsn, records: &[Vec<u8>]) -> Result<Option<Vec<Lsn>>> {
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
        let Some(positions) = found(&log, records) else { return Ok(None) };
        let mut unsynced = self.unsynced.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for at in &positions {
            unsynced.records.insert(*at, (0, true));
        }
        drop(unsynced);
        Ok(Some(positions))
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
        let (address, link) = self.address.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let epoch = self.client.claim(nonce, (&address, &link))?;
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
}
