//! \[DESIGN\] The graph's seeded pseudo-random numbers. They come from the
//! vector engines' one SplitMix64 generator (`engine::hnsw::random::Rng`).
//! Vamana's random initial graph and its random permutation [DiskANN,
//! NeurIPS 2019 Algorithm 3] come from the seed kept in the meta page,
//! never from a clock, so a build is the same on every run.

use crate::engine::hnsw::random::Rng;

/// A seeded generator, with the shuffle Vamana's order needs.
pub(super) struct Random(Rng);

impl Random {
    /// A generator from `seed`.
    pub(super) fn new(seed: u64) -> Random {
        Random(Rng::new(seed))
    }

    /// The next 64 random bits, for the tests' datasets.
    #[cfg(test)]
    pub(super) fn next(&mut self) -> u64 {
        self.0.next_u64()
    }

    /// A number below `n`, or 0 if `n` is 0. The modulo bias is below
    /// n / 2^64, far under anything a graph's quality could show.
    pub(super) fn below(&mut self, n: usize) -> usize {
        self.0.below(n)
    }

    /// `items` in a random order (Fisher and Yates, Durstenfeld's form).
    pub(super) fn shuffle<T>(&mut self, items: &mut [T]) {
        let mut left = items.len();
        while left > 1 {
            let pick = self.below(left);
            left = left.saturating_sub(1);
            items.swap(pick, left);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] The same seed gives the same sequence and a
    /// shuffle is a permutation, so builds repeat exactly (R-TEST-5).
    #[test]
    fn seeded_sequences_repeat_and_shuffles_permute() {
        let (mut a, mut b) = (Random::new(7), Random::new(7));
        assert!((0_u32..100).all(|_| a.next() == b.next()));
        let mut items: Vec<u32> = (0..1000).collect();
        Random::new(3).shuffle(&mut items);
        assert_ne!(items, (0..1000).collect::<Vec<_>>());
        items.sort_unstable();
        assert_eq!(items, (0..1000).collect::<Vec<_>>());
        assert_eq!(Random::new(1).below(0), 0);
        assert!((0_u32..1000).all(|_| a.below(10) < 10));
    }
}
