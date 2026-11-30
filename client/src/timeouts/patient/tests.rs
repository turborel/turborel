//! Unit tests of waits a signal interrupts, made again with the time left
//! (`patient.rs`, RULES.md D1471, R-TEST-1). Each interruption is made by a
//! stream or a call of the test's own, and each wait's time by a clock of
//! its own, so no signal is sent and no clock read.

use std::cell::RefCell;
use std::io::{self, ErrorKind, Read, Write};
use std::time::Duration;

use super::*;
use crate::connection::Result;

/// The limit the tests' waits are bounded by.
const LIMIT: Duration = Duration::from_secs(1);
/// How long a wait of the tests takes between two signals.
const STEP: Duration = Duration::from_millis(300);

/// Verifies: [DESIGN] RULES.md D1471, D1047. A call a signal interrupts is
/// asked again, given what is left of its limit: under a signal every 300
/// ms a wait of 1 s is given 1 s, then 700, 400 and 100 ms, and then fails
/// as timed out, as a connect then is told. One of no limit is asked again
/// with none, and an error that is no interruption is returned at once.
///
/// Regression test (R-TEST-7). It fails without the fix, where each call
/// made again was given the whole limit, so the wait never timed out and
/// ended only once the signals stopped.
#[test]
fn an_interrupted_wait_is_given_the_time_left() {
    let (mut given, mut looked) = (Vec::new(), 0_u32);
    let mut elapsed = || {
        looked = looked.saturating_add(1);
        STEP.saturating_mul(looked)
    };
    let waited = retried_within::<()>(Some(LIMIT), &mut elapsed, |left| {
        given.push(left);
        if given.len() > 100 { Ok(()) } else { Err(io::Error::from(ErrorKind::Interrupted)) }
    });
    assert_eq!(waited.unwrap_err().kind(), ErrorKind::TimedOut);
    let ms = |n: u64| Some(Duration::from_millis(n));
    assert_eq!(given, [ms(1000), ms(700), ms(400), ms(100)]);
    let told = super::super::io_failed("connect", &io::Error::from(ErrorKind::TimedOut));
    assert!(told.message.contains("did not answer in time"), "{told:?}");
    let mut times = 0_u32;
    let unlimited = retried_within(
        None,
        || Duration::MAX,
        |left| {
            times = times.saturating_add(1);
            assert_eq!(left, None);
            if times < 50 { Err(io::Error::from(ErrorKind::Interrupted)) } else { Ok(times) }
        },
    );
    assert_eq!(unlimited.unwrap(), 50);
    let refused = retried_within::<()>(Some(LIMIT), || Duration::ZERO, |_| Err(io::Error::from(ErrorKind::ConnectionRefused)));
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::ConnectionRefused);
}

/// A stream a signal interrupts `interrupted` times before each call is
/// done, which notes each limit it is bounded by. It reads `b'x'` and
/// takes every write.
struct Signalled {
    interrupted: u32,
    left: u32,
    bounds: RefCell<Vec<Option<Duration>>>,
}

impl Signalled {
    fn new(interrupted: u32) -> Signalled {
        Signalled { interrupted, left: interrupted, bounds: RefCell::new(Vec::new()) }
    }

    /// Fails as an interrupted call does, until it has `interrupted` times.
    fn signal(&mut self) -> io::Result<()> {
        if self.left == 0 {
            self.left = self.interrupted;
            return Ok(());
        }
        self.left = self.left.saturating_sub(1);
        Err(io::Error::from(ErrorKind::Interrupted))
    }
}

impl Read for Signalled {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.signal()?;
        buf.fill(b'x');
        Ok(buf.len())
    }
}

impl Write for Signalled {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.signal()?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.signal()
    }
}

/// Bounds `s`, noting the limit.
#[expect(clippy::unnecessary_wraps, reason = "RULES.md R-TEST-4: it is a connection's `Limit`, which may fail")]
fn noted(s: &Signalled, within: Option<Duration>) -> Result<()> {
    s.bounds.borrow_mut().push(within);
    Ok(())
}

/// Verifies: [DESIGN] RULES.md D1471, D1047. A connection's stream bounded
/// by its limit makes a read, a write and a flush a signal interrupts again
/// with the time left, bounding the stream by it, and puts its whole limit
/// back once the call is done. A wait past its limit fails as timed out,
/// `read_exact`'s too, rather than being asked again by the standard
/// library's loop with the whole limit. A stream not bounded here is asked
/// again as it is.
///
/// MC/DC of `patiently`'s two decisions, a limit set here and the time
/// left differing from it, and a limit set here and a wait shortened
/// (R-TEST-8). A bounded stream's first call is given its whole limit and
/// its calls made again the time left. An unbounded stream is never
/// bounded. A bounded stream no signal interrupts is bounded once alone,
/// its limit never put back, as no wait was shortened.
#[test]
fn a_stream_interrupted_waits_the_time_left() {
    let mut patient = Patient::bounded(Signalled::new(2), noted, Some(LIMIT)).unwrap();
    patient.clock = |_| STEP;
    let mut buf = [0_u8; 4];
    assert_eq!(patient.read(&mut buf).unwrap(), 4);
    assert_eq!(buf, *b"xxxx");
    let left = Some(LIMIT.saturating_sub(STEP));
    assert_eq!(*patient.get_ref().bounds.borrow(), [Some(LIMIT), left, left, Some(LIMIT)]);
    patient.get_ref().bounds.borrow_mut().clear();
    patient.write_all(b"ab").unwrap();
    patient.flush().unwrap();
    assert_eq!(*patient.get_ref().bounds.borrow(), [left, left, Some(LIMIT), left, left, Some(LIMIT)]);
    let mut late = Patient::bounded(Signalled::new(u32::MAX), noted, Some(LIMIT)).unwrap();
    late.clock = |_| LIMIT;
    assert_eq!(late.read_exact(&mut buf).unwrap_err().kind(), ErrorKind::TimedOut);
    assert_eq!(late.flush().unwrap_err().kind(), ErrorKind::TimedOut);
    assert_eq!(late.get_ref().bounds.borrow().last(), Some(&Some(LIMIT)), "its whole limit put back");
    let mut unbounded = Patient::new(Signalled::new(3));
    assert_eq!(unbounded.read(&mut buf).unwrap(), 4);
    assert!(unbounded.get_ref().bounds.borrow().is_empty());
    assert!(unbounded.limit().is_none());
    let mut calm = Patient::bounded(Signalled::new(0), noted, Some(LIMIT)).unwrap();
    assert_eq!(calm.read(&mut buf).unwrap(), 4);
    assert_eq!(*calm.get_ref().bounds.borrow(), [Some(LIMIT)], "bounded as it was made, and never again");
}
