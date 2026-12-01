//! \[DESIGN\] A wait of a thread's read or write of its connection that a
//! signal interrupts, made again with the time left (RULES.md D1047,
//! D1471). A read or a write apart from the runtime waits on its socket
//! as `Direct::wait` set it. A signal that reaches the thread ends the
//! call with `ErrorKind::Interrupted` and nothing lost. Made again with the
//! whole wait, a call under signals that come more often than its wait
//! would never end. So the wait is measured from a monotonic clock as it
//! begins, set to what is left of it before the call is made again, and
//! once nothing is left the call is not made again, as a wait that ran
//! out.

use std::io::{self, ErrorKind};
use std::time::{Duration, Instant};

use crate::transport::Direct;

/// How long a thread's reads and writes may wait, and when the wait began.
#[derive(Clone, Copy)]
pub(super) struct Budget {
    within: Duration,
    began: Instant,
    /// How long the wait has taken, the monotonic clock's (`Instant::elapsed`)
    /// but in a test.
    clock: fn(&Instant) -> Duration,
}

impl Budget {
    /// A wait of `within`, from now.
    pub(super) fn from_now(within: Duration) -> Budget {
        Budget { within, began: Instant::now(), clock: Instant::elapsed }
    }

    /// A wait of `within`, from now, whose time taken `clock` tells.
    #[cfg(test)]
    pub(super) fn clocked(within: Duration, clock: fn(&Instant) -> Duration) -> Budget {
        Budget { clock, ..Budget::from_now(within) }
    }
}

/// Whether a call of `direct` that failed with `e` is made again. It is if
/// a signal interrupted it. Under `budget` its wait is first set to what is
/// left of it, and once nothing is left it is not made again. A call of no
/// budget waits as its wait was set.
///
/// # Errors
///
/// `e`, if no signal interrupted the call, and the system's if the wait
/// cannot be set.
pub(super) fn again(direct: &mut dyn Direct, e: io::Error, budget: Option<Budget>) -> io::Result<bool> {
    if e.kind() != ErrorKind::Interrupted {
        return Err(e);
    }
    let Some(budget) = budget else { return Ok(true) };
    let left = budget.within.saturating_sub((budget.clock)(&budget.began));
    if left.is_zero() {
        return Ok(false);
    }
    direct.wait(left)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    /// The wait of the tests.
    const WITHIN: Duration = Duration::from_secs(1);
    /// How long the tests' waits have taken between two signals.
    const STEP: Duration = Duration::from_millis(300);

    /// A socket of no bytes whose every wait set is noted.
    #[derive(Default)]
    struct Noted(Vec<Duration>);

    impl Read for Noted {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::from(ErrorKind::Interrupted))
        }
    }

    impl Write for Noted {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(ErrorKind::Interrupted))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Direct for Noted {
        fn wait(&mut self, within: Duration) -> io::Result<()> {
            self.0.push(within);
            Ok(())
        }
    }

    /// Verifies: [DESIGN] RULES.md D1471, D1047. A read or a write of a
    /// connection apart from the runtime that a signal interrupts is made
    /// again with its wait set to the time left, and not once nothing is
    /// left, as a wait run out. One of no budget is made again as its wait
    /// was set, and an error that is no interruption is no retry.
    ///
    /// Regression test (R-TEST-7). It fails without the fix, where a call
    /// was made again with its whole wait, so a wait under a signal every
    /// 300 ms of 1 s never ran out.
    #[test]
    fn an_interrupted_wait_is_set_to_the_time_left() {
        let mut socket = Noted::default();
        let budget = Some(Budget::clocked(WITHIN, |_| STEP));
        let e = || io::Error::from(ErrorKind::Interrupted);
        assert!(again(&mut socket, e(), budget).unwrap());
        assert_eq!(socket.0, [WITHIN.saturating_sub(STEP)]);
        let spent = Some(Budget::clocked(WITHIN, |_| WITHIN));
        assert!(!again(&mut socket, e(), spent).unwrap(), "no time is left");
        assert!(again(&mut socket, e(), None).unwrap());
        assert_eq!(socket.0.len(), 1, "no wait set but the first's");
        let gone = again(&mut socket, io::Error::from(ErrorKind::ConnectionReset), budget).unwrap_err();
        assert_eq!(gone.kind(), ErrorKind::ConnectionReset);
    }
}
