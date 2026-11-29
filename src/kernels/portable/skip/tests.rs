//! Unit tests of the portable skip of codes (`skip.rs`).

use super::*;

/// Verifies: [DESIGN] RULES.md D1359. A set of byte values holds each
/// value it was made of and no other, of none, of all, of each value
/// alone and of every third, both tables and every bit of them used.
#[test]
fn a_set_holds_the_values_it_was_made_of() {
    assert_eq!(ByteSet::of(|_| false), ByteSet::default());
    assert_eq!(ByteSet::of(|_| true), ByteSet { low: [u8::MAX; 16], high: [u8::MAX; 16] });
    for one in 0..=u8::MAX {
        let set = ByteSet::of(|v| v == one);
        assert!((0..=u8::MAX).all(|v| set.holds(v) == (v == one)), "{one} alone");
    }
    let thirds = ByteSet::of(|v| v % 3 == 0);
    assert!((0..=u8::MAX).all(|v| thirds.holds(v) == (v % 3 == 0)));
}

/// Verifies: [DESIGN] RULES.md D1359. A skip stops at the first code its
/// set holds, or the first quoted octet the other holds, and tells which;
/// an escape not quoted never stops it, though the codes' set holds it,
/// and a quoted escape is an octet like any other; the codes from the
/// length on are never judged; and at the end it tells whether the codes
/// end in an escape not quoted.
#[test]
fn a_skip_stops_at_the_first_code_that_changes_the_state() {
    let stops = Stops { escape: 9, coded: ByteSet::of(|c| c == 1 || c == 9), quoted: ByteSet::of(|o| o == 2) };
    assert_eq!(skip_codes(&[0, 0, 1, 1], 4, &stops), (2, false), "a code");
    assert_eq!(skip_codes(&[0, 9, 1, 9, 2], 5, &stops), (4, true), "a quoted octet, past a code quoted not held");
    assert_eq!(skip_codes(&[9, 9, 0, 1], 4, &stops), (3, false), "an even run of escapes quotes nothing after it");
    assert_eq!(skip_codes(&[9, 9, 9, 9], 4, &stops), (4, false), "escapes quoted, not held");
    let escapes = Stops { quoted: ByteSet::of(|o| o == 9), ..stops };
    assert_eq!(skip_codes(&[0, 9, 9], 3, &escapes), (2, true), "a quoted escape held");
    assert_eq!(skip_codes(&[0, 0, 1], 2, &stops), (2, false), "past the length");
    assert_eq!(skip_codes(&[0, 9, 1], 2, &stops), (2, true), "ends in an escape");
    assert_eq!(skip_codes(&[0, 9], 5, &stops), (2, true), "the length past the codes");
    assert_eq!(skip_codes(&[], 3, &stops), (0, false));
}
