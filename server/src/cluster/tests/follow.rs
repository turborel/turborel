//! A writer catches up with its range's log through its claim before it
//! writes, a read from a log node behind the group asked again (RULES.md
//! D3107, D3114).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use turborel::error::Result;
use turborel_replication::Lsn;

use super::super::client::Read;
use super::super::clock::Clock;
use super::super::follow::caught_up;

/// A clock whose sleeps pass at once, counted.
#[derive(Default)]
struct Counted {
    micros: AtomicU64,
    sleeps: AtomicU64,
}

impl Clock for Counted {
    fn now(&self) -> Duration {
        Duration::from_micros(self.micros.load(Ordering::Relaxed))
    }
    fn sleep(&self, time: Duration) {
        let micros = u64::try_from(time.as_micros()).unwrap();
        self.micros.fetch_add(micros, Ordering::Relaxed);
        self.sleeps.fetch_add(1_u64, Ordering::Relaxed);
    }
}

/// A record at `at`.
fn at(at: u64) -> (Lsn, Vec<u8>) {
    (Lsn(at), at.to_le_bytes().to_vec())
}

/// Reads answered from `answers` in turn, the last again once they end,
/// each checked to be asked from the position given with it.
fn answered(answers: Vec<(u64, Read)>) -> impl FnMut(Lsn) -> Result<Read> {
    let mut given = answers.into_iter();
    let mut last: Option<(u64, Read)> = None;
    move |from: Lsn| {
        if let Some(next) = given.next() {
            last = Some(next);
        }
        let (asked, read) = last.clone().unwrap();
        assert_eq!(from, Lsn(asked), "read from the position after the last replayed");
        Ok(read)
    }
}

/// Verifies: [EXTENSION] RULES.md D3114, D3107. A writer claiming at 10
/// whose reads are answered first by a log node behind the group, which
/// tells the log committed through 4 only, reads again a tick later until
/// one tells it committed through the claim, and replays every record
/// before the claim, 5 and 7 among them, before it writes. Regression
/// test (R-TEST-7): a read answered short of the claim was taken for the
/// end of the log, and the writer, promoted, never held the rows the
/// writer before it committed past that read.
#[test]
fn a_writer_replays_through_its_claim_though_a_read_comes_from_a_node_behind() {
    let clock = Counted::default();
    let read = answered(vec![
        (1_u64, (Lsn(4_u64), vec![at(1_u64), at(2_u64), at(3_u64), at(4_u64)])),
        (5_u64, (Lsn(4_u64), Vec::new())),
        (5_u64, (Lsn(10_u64), vec![at(5_u64), at(7_u64)])),
        (8_u64, (Lsn(10_u64), Vec::new())),
    ]);
    let mut replayed = Vec::new();
    let replay = |records: Vec<(Lsn, Vec<u8>)>| {
        replayed.extend(records.into_iter().map(|(at, _)| at.0));
        Ok(())
    };
    let waits: &dyn Clock = &clock;
    let timing = (waits, Duration::from_secs(60_u64), Duration::from_millis(10_u64));
    let next = caught_up((Lsn(10_u64), Lsn(1_u64)), timing, read, replay).unwrap();
    assert_eq!(next, Lsn(8_u64));
    assert_eq!(replayed, vec![1_u64, 2_u64, 3_u64, 4_u64, 5_u64, 7_u64]);
    assert_eq!(clock.sleeps.load(Ordering::Relaxed), 2_u64, "asked again a tick later each time it was short");
}

/// Verifies: [EXTENSION] RULES.md D3114. A writer whose reads never tell
/// the log committed through its claim fails once its patience is spent,
/// and is not promoted.
#[test]
fn a_writer_whose_log_stays_short_of_its_claim_fails_in_time() {
    let clock = Counted::default();
    let read = answered(vec![(1_u64, (Lsn(4_u64), vec![at(1_u64)])), (2_u64, (Lsn(4_u64), Vec::new()))]);
    let waits: &dyn Clock = &clock;
    let timing = (waits, Duration::from_secs(1_u64), Duration::from_millis(10_u64));
    let failed = caught_up((Lsn(10_u64), Lsn(1_u64)), timing, read, |_| Ok(()));
    assert!(failed.is_err_and(|e| e.msg.contains("short of the claim")));
    assert!(clock.now() >= Duration::from_secs(1_u64));
}
