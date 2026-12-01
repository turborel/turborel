//! \[EXTENSION\] The bytes a connection's wire received and sent (RULES.md
//! D1488), as CONNECTIONS shows them of each connection and SERVER of them
//! all. They are the bytes of the protocol's frames as they cross, each
//! compressed one counted as sent, and TLS's own records left out. A frame
//! received is counted as it is taken, and the replies as they are queued
//! to be written.
//!
//! Only the thread holding the wire writes them, one at a time, by a
//! relaxed add on the connection's own block. Its block is alone on its
//! cache lines, so no two connections write one, and nothing is locked.
//! The server's sum adds the blocks of the connections served to those of
//! the connections closed, which each one's adds as its row goes
//! (`shown.rs`).

use std::sync::atomic::{AtomicU64, Ordering};

/// A connection's bytes, alone on its cache lines, a pair of 64-byte lines
/// as a processor's adjacent-line prefetcher moves them (RULES.md D782).
#[repr(align(128))]
#[derive(Debug, Default)]
pub(crate) struct Traffic {
    received: AtomicU64,
    sent: AtomicU64,
}

/// A byte count from a length.
fn bytes(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

impl Traffic {
    /// `n` more bytes received.
    pub(crate) fn received(&self, n: usize) {
        self.received.fetch_add(bytes(n), Ordering::Relaxed);
    }

    /// `n` more bytes sent.
    pub(crate) fn sent(&self, n: usize) {
        self.sent.fetch_add(bytes(n), Ordering::Relaxed);
    }

    /// The bytes received and sent so far.
    pub(crate) fn now(&self) -> (u64, u64) {
        (self.received.load(Ordering::Relaxed), self.sent.load(Ordering::Relaxed))
    }

    /// Adds `other`'s bytes, a connection's that closed, to its own.
    pub(crate) fn add(&self, other: &Traffic) {
        let (received, sent) = other.now();
        self.received.fetch_add(received, Ordering::Relaxed);
        self.sent.fetch_add(sent, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D1488. A connection's bytes add up
    /// apart, received and sent, and another's are added to a sum.
    #[test]
    fn bytes_received_and_sent_add_up() {
        let (one, sum) = (Traffic::default(), Traffic::default());
        one.received(3);
        one.sent(5);
        one.received(4);
        assert_eq!(one.now(), (7, 5));
        sum.add(&one);
        sum.add(&one);
        assert_eq!(sum.now(), (14, 10));
    }
}
