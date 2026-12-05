use super::*;

/// Verifies: [EXTENSION] RULES.md D3779. A reading names its range in its
/// low bits, follows the wall clock in counts of COUNT_MICROS, and is past every reading taken or
/// seen even when the wall clock stands or goes back, so two readings of
/// one clock never tie and readings of two ranges never do.
#[test]
fn a_reading_is_past_every_one_taken_or_seen() {
    let clock = Hybrid::new(3).unwrap();
    let at = |micros| Duration::from_micros(micros);
    let first = clock.now(at(1_000_000));
    assert_eq!(first & RANGE_MASK, 3);
    assert_eq!(first.checked_shr(RANGE_BITS), Some(62_500));
    let second = clock.now(at(1_000_000));
    assert!(second > first && second & RANGE_MASK == 3);
    let back = clock.now(at(10));
    assert!(back > second);
    let other = Hybrid::new(4).unwrap();
    assert_ne!(other.now(at(1_000_000)), first);
    let told = back.saturating_add(5 << RANGE_BITS);
    other.saw(told);
    let after = other.now(at(1));
    assert!(after > told && after & RANGE_MASK == 4);
    assert_eq!(other.last(), after);
    let later = clock.now(at(9_000_000));
    assert_eq!(later.checked_shr(RANGE_BITS), Some(562_500));
}

/// Verifies: [EXTENSION] RULES.md D3779. A range numbered at
/// MOST_RANGES or past it has no clock, as its readings would name
/// another range, and a wall clock past what a reading holds reads as the
/// greatest reading, still naming its range.
#[test]
fn a_clock_names_ranges_below_most_ranges_alone() {
    assert!(Hybrid::new(MOST_RANGES - 1).is_ok());
    assert_eq!(Hybrid::new(MOST_RANGES).unwrap_err().code, Code::Unsupported);
    let clock = Hybrid::new(7).unwrap();
    let far = clock.now(Duration::from_secs(u64::MAX));
    assert_eq!(far, (u64::MAX & !RANGE_MASK) | 7);
}
