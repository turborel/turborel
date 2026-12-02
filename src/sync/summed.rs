//! \[DESIGN\] A count that the threads doing some work add to, each on a
//! stripe of its own, and that a reader sums as it reads (RULES.md D2640).
//! A stripe is alone on its cache lines (`Alone`, RULES.md D782), and a
//! thread adds to the one `thread_stripe` gives it, by one relaxed add. So
//! threads adding at once seldom share a line, none takes a lock, and the
//! reader stops none of them. A reader sees each stripe as it was at some
//! moment of its read, so a sum read while the work goes on is a count it
//! passed through or will, never more than was added.
//!
//! What is counted is chosen by the one who makes it. A count that one
//! thread alone adds to takes one stripe, and one that a part's workers
//! add to takes as many as the part runs threads, so a statement run on
//! one thread allocates one line for it.

use std::sync::atomic::{AtomicU64, Ordering};

use super::{Alone, thread_stripe};

/// \[DESIGN\] A count kept by stripe, as the module says.
#[derive(Debug)]
pub(crate) struct Summed(Box<[Alone<AtomicU64>]>);

impl Summed {
    /// A count of `stripes` stripes, at least one.
    pub(crate) fn new(stripes: usize) -> Summed {
        Summed((0..stripes.max(1)).map(|_| Alone(AtomicU64::new(0))).collect())
    }

    /// Adds `n` on the thread's stripe. It wraps only past 2^64.
    #[inline]
    pub(crate) fn add(&self, n: u64) {
        if let Some(stripe) = self.0.get(thread_stripe(self.0.len())) {
            stripe.fetch_add(n, Ordering::Relaxed);
        }
    }

    /// The sum of its stripes now.
    pub(crate) fn sum(&self) -> u64 {
        self.0.iter().map(|stripe| stripe.load(Ordering::Relaxed)).fold(0_u64, u64::saturating_add)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2640. What threads add on their
    /// stripes sums to all they added, of one stripe or of several, and a
    /// count asked for no stripe keeps one.
    #[test]
    fn a_summed_count_reads_all_its_threads_added() {
        for stripes in [0, 1, 4] {
            let summed = std::sync::Arc::new(Summed::new(stripes));
            let threads: Vec<_> = (0..4_u64)
                .map(|n| {
                    let summed = std::sync::Arc::clone(&summed);
                    std::thread::spawn(move || (0..100).for_each(|_| summed.add(n)))
                })
                .collect();
            threads.into_iter().for_each(|t| t.join().unwrap());
            assert_eq!(summed.sum(), 600, "{stripes} stripes");
        }
    }
}
