//! A commit of a primary's service still in flight as the service ends is
//! answered by what that service committed, never by a later service of
//! the same replica, whose start counts the log it took over committed
//! (RULES.md D3112).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use turborel::db::Standby;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::{Log, Lsn};
use turborel_replication::driver::Unwatched;
use turborel_replication::{Consensus, Driver, Input, Output, Role};

use crate::driver::{Stepping, parts};

/// A consensus giving each append the next position, and at each tick
/// the outputs of the next step of its script.
struct Played {
    next: u64,
    script: Vec<Vec<Output>>,
}

impl Consensus for Played {
    fn name(&self) -> &'static str {
        "played"
    }
    fn step(&mut self, input: Input, out: &mut Vec<Output>) {
        if input == Input::Tick {
            if !self.script.is_empty() {
                out.extend(self.script.remove(0));
            }
        } else if let Input::Append(record) = input {
            self.next = self.next.checked_add(1_u64).unwrap();
            out.extend([Output::Assigned(Lsn(self.next)), Output::Persist { at: Lsn(self.next), record }]);
        }
    }
}

/// A standby keeping the log each promotion gives it, holding the log
/// through what it is given to replay.
#[derive(Default)]
struct Keeping {
    logs: Mutex<Vec<Arc<dyn Log>>>,
    holds: AtomicU64,
}

impl Standby for Keeping {
    fn replay(&self, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<Lsn> {
        let last = records.last().transpose()?.map_or(Lsn(0_u64), |(at, _)| at);
        self.holds.fetch_max(last.0, Ordering::SeqCst);
        Ok(last)
    }
    fn promote(&self, log: Arc<dyn Log>) -> Result<()> {
        self.logs.lock().unwrap_or_else(PoisonError::into_inner).push(log);
        Ok(())
    }
    fn retire(&self) -> Result<()> {
        Ok(())
    }
    fn depose(&self) -> Result<()> {
        Ok(())
    }
    fn export(&self) -> Result<Box<dyn turborel::db::StateSource>> {
        Err(SqlError::new(Code::Api, "[TOOL] nothing to export"))
    }
    fn import(&self, _: Box<dyn turborel::db::StateSource>) -> Result<Lsn> {
        Err(SqlError::new(Code::Api, "[TOOL] nothing to import"))
    }
    fn reopen(&self) -> Result<Lsn> {
        Ok(Lsn(self.holds.load(Ordering::SeqCst)))
    }
}

/// A replica serving view 1, its database's record appended at 1, with
/// `then` the steps after: its service ends, a view 3 it serves again
/// takes over a log holding another record at 1 and one at 2, delivered,
/// and the database holds them. It gives the driver and the log of each
/// service.
fn served_again(then: Vec<Vec<Output>>) -> (Arc<Driver>, Arc<dyn Log>, Keeping) {
    let mut script = vec![vec![Output::Role(Role::Primary { view: 1_u64 })]];
    script.extend(then);
    script.push(vec![Output::Role(Role::Backup)]);
    script.push(vec![
        Output::Truncate { after: Lsn(0_u64) },
        Output::Persist { at: Lsn(1_u64), record: b"another's".as_slice().into() },
        Output::Persist { at: Lsn(2_u64), record: b"after".as_slice().into() },
        Output::Deliver { through: Lsn(2_u64) },
        Output::Role(Role::Primary { view: 3_u64 }),
    ]);
    let steps = script.len();
    let driver = Driver::new(parts(Box::new(Played { next: 0_u64, script }), Arc::new(Stepping), Arc::new(Unwatched)));
    let standby = Keeping::default();
    driver.turn(&standby).unwrap();
    let first = Arc::clone(&standby.logs.lock().unwrap()[0]);
    assert_eq!(first.append(b"mine").unwrap(), Lsn(1_u64));
    for _ in 1_usize..steps {
        driver.turn(&standby).unwrap();
    }
    assert_eq!(standby.logs.lock().unwrap().len(), 2_usize, "served again: {}", driver.describe());
    (driver, first, standby)
}

/// Verifies: [EXTENSION] RULES.md D3112, D25, D1618. A commit of the
/// first service, its sync still waiting as the service ended and the
/// replica served view 3, is refused as a connection lost, though view 3
/// counts position 1 committed, as the record there is another's. The
/// first service's log takes no record either. Regression test
/// (R-TEST-7): the sync was answered committed by the later service's
/// start, and a commit whose record another replaced was acknowledged.
#[test]
fn a_sync_of_an_ended_service_is_never_answered_by_a_later_one() {
    let (driver, first, standby) = served_again(Vec::new());
    let refused = first.sync(Lsn(1_u64)).err().map(|e| (e.code, e.state));
    assert_eq!(refused, Some((Code::Connection, Some(SqlState::CONNECTION_FAILURE))), "{}", driver.describe());
    let appended = first.append(b"late").err().map(|e| e.code);
    assert_eq!(appended, Some(Code::Connection), "the ended service's log takes no record");
    let second = Arc::clone(&standby.logs.lock().unwrap()[1]);
    assert_eq!(second.sync(Lsn(2_u64)).map_err(|e| e.msg), Ok(()), "the service now answers syncs of the log it took over");
}

/// Verifies: [EXTENSION] RULES.md D3112, D57. A record the first service
/// had committed before it ended, as a reconfiguration's record is just
/// before its database is deposed, is answered committed, whatever later
/// services serve.
#[test]
fn a_sync_of_a_record_its_service_committed_is_answered_after_it_ended() {
    let (driver, first, _standby) = served_again(vec![vec![Output::Committed(Lsn(1_u64))]]);
    assert_eq!(first.sync(Lsn(1_u64)).map_err(|e| e.msg), Ok(()), "{}", driver.describe());
}
