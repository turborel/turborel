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
//! thread alone adds to takes one stripe, kept inline in the count with no
//! allocation of its own, and one that a part's workers add to takes as
//! many as the part runs threads, so a statement run on one thread
//! allocates nothing for it.

use std::sync::atomic::{AtomicU64, Ordering};

use super::{Alone, thread_stripe};

/// \[DESIGN\] `N` counts kept by stripe, as the module says, all `N` of a
/// stripe on its one pair of lines. So counts a thread moves together, as
/// a write moves several of a table's, take one line, not one each. One
/// stripe is held inline, and several in a slice of their own.
#[derive(Debug)]
pub(crate) enum Sums<const N: usize> {
    /// The one stripe of counts that one thread adds to.
    One(Alone<[AtomicU64; N]>),
    /// The stripes of counts that several threads add to.
    Many(Box<[Alone<[AtomicU64; N]>]>),
}

/// A stripe of `N` counts, each at zero.
fn stripe<const N: usize>() -> Alone<[AtomicU64; N]> {
    Alone(std::array::from_fn(|_| AtomicU64::new(0)))
}

impl<const N: usize> Sums<N> {
    /// Counts of `stripes` stripes, at least one.
    pub(crate) fn new(stripes: usize) -> Sums<N> {
        if stripes <= 1 { Sums::One(stripe()) } else { Sums::Many((0..stripes).map(|_| stripe()).collect()) }
    }

    /// Its stripes.
    fn stripes(&self) -> &[Alone<[AtomicU64; N]>] {
        match self {
            Sums::One(one) => std::slice::from_ref(one),
            Sums::Many(many) => many,
        }
    }

    /// Adds each of `added` to its count, on the thread's stripe. A count wraps
    /// only past 2^64.
    #[inline]
    pub(crate) fn add(&self, added: [u64; N]) {
        let stripe = match self {
            Sums::One(one) => Some(one),
            Sums::Many(many) => many.get(thread_stripe(many.len())),
        };
        if let Some(stripe) = stripe {
            for (count, n) in stripe.iter().zip(added).filter(|(_, n)| *n != 0) {
                count.fetch_add(n, Ordering::Relaxed);
            }
        }
    }

    /// The sums of its stripes now, count by count.
    pub(crate) fn sums(&self) -> [u64; N] {
        let mut sums = [0_u64; N];
        for stripe in self.stripes() {
            for (sum, count) in sums.iter_mut().zip(stripe.iter()) {
                *sum = sum.saturating_add(count.load(Ordering::Relaxed));
            }
        }
        sums
    }
}

/// \[DESIGN\] One count kept by stripe.
#[derive(Debug)]
pub(crate) struct Summed(Sums<1>);

impl Summed {
    /// A count of `stripes` stripes, at least one.
    pub(crate) fn new(stripes: usize) -> Summed {
        Summed(Sums::new(stripes))
    }

    /// Adds `n` on the thread's stripe.
    #[inline]
    pub(crate) fn add(&self, n: u64) {
        self.0.add([n]);
    }

    /// The sum of its stripes now.
    pub(crate) fn sum(&self) -> u64 {
        let [sum] = self.0.sums();
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2640. What threads add on their
    /// stripes sums to all they added, of one stripe or of several, and a
    /// count asked for no stripe keeps one. One stripe is held inline.
    #[test]
    fn a_summed_count_reads_all_its_threads_added() {
        for stripes in [0, 1, 4] {
            let summed = std::sync::Arc::new(Summed::new(stripes));
            let threads: Vec<_> = (0..4_u64)
                .map(|n| {
                    let summed = std::sync::Arc::clone(&summed);
                    std::thread::spawn(move || (0..100_u32).for_each(|_| summed.add(n)))
                })
                .collect();
            for t in threads {
                t.join().unwrap();
            }
            assert_eq!(summed.sum(), 600, "{stripes} stripes");
            assert_eq!(matches!(summed.0, Sums::One(_)), stripes <= 1, "one stripe held inline");
        }
    }

    /// Verifies: [DESIGN] RULES.md D2640. Counts kept together on a stripe
    /// sum apart, each to what was added to it alone, a zero adding nothing.
    #[test]
    fn counts_kept_together_sum_apart() {
        let sums = Sums::<3>::new(2);
        sums.add([1, 0, 5]);
        sums.add([2, 7, 0]);
        assert_eq!(sums.sums(), [3, 7, 5]);
    }
}
