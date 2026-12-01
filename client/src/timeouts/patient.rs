//! \[DESIGN\] Waits a signal interrupts, made again with the time left of
//! their limit (RULES.md D1047, D1471). A call that waits in the system
//! under a timeout returns `ErrorKind::Interrupted` when a signal reaches
//! its thread, with nothing lost. Made again with the whole limit, a wait
//! under signals that come more often than its limit would never time
//! out. So each wait is measured from a monotonic clock as it begins, and
//! made again with what is left of its limit, and once nothing is left it
//! fails as timed out.
//!
//! A connection's stream is read and written through `Patient`, so every
//! read and write, `read_exact`'s and `write_all`'s each, is so bounded.
//! The standard library's own loops make a call again with its whole
//! limit, and they never see an interruption here.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use super::Limit;

/// `io`, given the time it may wait, `within` at first. Each time a signal
/// interrupts it (`ErrorKind::Interrupted`) it is asked again, given what
/// is left of `within` once `elapsed`, the time since the wait began, is
/// taken from it. None is no limit, so it is asked again with none. Once
/// nothing is left it fails as timed out.
///
/// # Errors
///
/// `io`'s error if it is no interruption, and `TimedOut` once signals have
/// interrupted it past `within`.
pub(crate) fn retried_within<T>(
    within: Option<Duration>,
    mut elapsed: impl FnMut() -> Duration,
    mut io: impl FnMut(Option<Duration>) -> io::Result<T>,
) -> io::Result<T> {
    let mut left = within;
    loop {
        let e = match io(left) {
            Ok(done) => return Ok(done),
            Err(e) => e,
        };
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
        if let Some(limit) = within {
            let rest = limit.saturating_sub(elapsed());
            if rest.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "signals interrupted the wait until its limit had passed"));
            }
            left = Some(rest);
        }
    }
}

/// `io`, made again with the time left of `within` as `retried_within`
/// says, measured by the monotonic clock from now.
///
/// # Errors
///
/// As `retried_within`'s.
pub(crate) fn within<T>(within: Option<Duration>, io: impl FnMut(Option<Duration>) -> io::Result<T>) -> io::Result<T> {
    let began = Instant::now();
    retried_within(within, || began.elapsed(), io)
}

/// How long a wait has taken, of the instant it began. A connection's is
/// the monotonic clock's (`Instant::elapsed`), and a test gives its own.
pub(crate) type Clock = fn(&Instant) -> Duration;

/// A stream whose reads and writes a signal interrupts are made again with
/// the time left of the limit it bounds them by. A stream it does not
/// bound, as one given to `Connection::open` whose maker bounds it, is
/// asked again as it is.
pub(crate) struct Patient<S> {
    stream: S,
    /// How its waits are bounded, and the limit set, if they are bounded
    /// here.
    bound: Option<(Limit<S>, Option<Duration>)>,
    /// How long a wait has taken.
    clock: Clock,
}

impl<S> Patient<S> {
    /// `stream`, its waits not bounded here.
    pub(crate) fn new(stream: S) -> Patient<S> {
        Patient { stream, bound: None, clock: Instant::elapsed }
    }

    /// `stream`, its waits bounded by `within` through `limit`.
    ///
    /// # Errors
    ///
    /// `limit`'s, if the system cannot bound it.
    pub(crate) fn bounded(stream: S, limit: Limit<S>, within: Option<Duration>) -> crate::connection::Result<Patient<S>> {
        let mut patient = Patient::new(stream);
        patient.bound(limit, within)?;
        Ok(patient)
    }

    /// The stream.
    #[cfg(test)]
    pub(crate) fn get_ref(&self) -> &S {
        &self.stream
    }

    /// The stream, given back.
    pub(crate) fn into_inner(self) -> S {
        self.stream
    }

    /// Bounds its waits from now on by `within`, through `limit`.
    ///
    /// # Errors
    ///
    /// `limit`'s, if the system cannot bound it.
    pub(crate) fn bound(&mut self, limit: Limit<S>, within: Option<Duration>) -> crate::connection::Result<()> {
        limit(&self.stream, within)?;
        self.bound = Some((limit, within));
        Ok(())
    }

    /// How its waits are bounded, if they are bounded here.
    pub(crate) fn limit(&self) -> Option<Limit<S>> {
        self.bound.map(|(limit, _)| limit)
    }

    /// `op` of the stream, made again while a signal interrupts it. Of a
    /// stream bounded here each wait made again is bounded by the time
    /// left, and the whole limit is put back after.
    fn patiently<T>(&mut self, mut op: impl FnMut(&mut S) -> io::Result<T>) -> io::Result<T> {
        let Patient { stream, bound, clock } = self;
        let (limit, set) = match *bound {
            Some((limit, set)) => (Some(limit), set),
            None => (None, None),
        };
        let began = Instant::now();
        let mut shortened = false;
        let done = retried_within(
            set,
            || clock(&began),
            |left| {
                if let Some(limit) = limit
                    && left != set
                {
                    limit(stream, left).map_err(|e| io::Error::other(e.message))?;
                    shortened = true;
                }
                op(stream)
            },
        );
        if let Some(limit) = limit
            && shortened
        {
            limit(stream, set).map_err(|e| io::Error::other(e.message))?;
        }
        done
    }
}

impl<S: Read> Read for Patient<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.patiently(|s| s.read(buf))
    }
}

impl<S: Write> Write for Patient<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.patiently(|s| s.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.patiently(Write::flush)
    }
}

// Unit tests of waits made again with the time left (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
