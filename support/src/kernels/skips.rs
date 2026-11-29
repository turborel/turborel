//! The contract of the skip of codes (RULES.md D1359). The place a skip
//! stops at, and whether it is quoted, are those of a reading a code at a
//! time of sets held as plain functions.

use turborel::kernels::Kernels;
use turborel::kernels::portable::skip::{ByteSet, Stops};

/// The codes a set holds, not quoted.
fn coded(code: u8) -> bool {
    code % 5 == 1 || code == 200
}

/// The octets a set holds, quoted.
fn quoted(octet: u8) -> bool {
    octet.is_multiple_of(3)
}

/// A code neither set holds.
const FILLER: u8 = 2;

/// A code both hold, after the codes judged.
const AHEAD: u8 = 6;

/// The skip a code at a time of `codes`, to `len`, by `coded` and
/// `quoted` and the escape `escape`.
fn plainly(codes: &[u8], len: usize, escape: u8) -> (usize, bool) {
    let mut at_quoted = false;
    for (at, &code) in codes.iter().enumerate().take(len) {
        let stops = if at_quoted { quoted(code) } else { code != escape && coded(code) };
        if stops {
            return (at, at_quoted);
        }
        at_quoted = !at_quoted && code == escape;
    }
    (len.min(codes.len()), at_quoted)
}

/// Places either side of a step's edges, of the first, second and third
/// steps of 32 and 64.
const PLACES: [usize; 13] = [0, 1, 30, 31, 32, 33, 62, 63, 64, 65, 126, 127, 128];

/// The lengths tried, short and either side of one, two and four steps of 32.
const LENGTHS: [usize; 13] = [0, 1, 2, 31, 32, 33, 63, 64, 65, 66, 127, 128, 129];

/// Checks `codes`, to `len`, of `kernels` against the skip a code at a
/// time. It tries them with codes after `len` that would stop it, with
/// none, and with `len` past the codes. `what` names the case, made only of a failure.
fn same(kernels: &dyn Kernels, (codes, len): (&[u8], usize), stops: &Stops, what: &dyn Fn() -> String) {
    let mut ahead = codes.to_vec();
    ahead.resize(codes.len() + 70, AHEAD);
    assert_eq!(kernels.skip_codes(&ahead, len, stops), plainly(&ahead, len, stops.escape), "{}, codes after", what());
    assert_eq!(kernels.skip_codes(codes, len, stops), plainly(codes, len, stops.escape), "{}", what());
    assert_eq!(kernels.skip_codes(codes, len + 5, stops), plainly(codes, len + 5, stops.escape), "{}, past the end", what());
}

/// Checks the skip of `kernels` (RULES.md D1359) against a reading a code
/// at a time, of the escape 255 and of one the codes' set holds, which
/// does not stop a skip, at every length to past four steps of 32.
pub(super) fn skipping(kernels: &dyn Kernels) {
    for escape in [u8::MAX, 1] {
        let stops = Stops { escape, coded: ByteSet::of(coded), quoted: ByteSet::of(quoted) };
        for len in LENGTHS {
            every_value(kernels, &stops, len);
            escape_runs(kernels, &stops, len);
        }
    }
}

/// Checks every code value at each place either side of a step's edges
/// of `len` codes, quoted by runs of 0 to 3 escapes, an even run quoting
/// an escape.
fn every_value(kernels: &dyn Kernels, stops: &Stops, len: usize) {
    for place in PLACES.into_iter().filter(|&p| p < len) {
        for run in (0..=3).filter(|&r| r <= place) {
            for value in 0..=u8::MAX {
                let mut codes = vec![FILLER; len];
                codes[place - run..place].fill(stops.escape);
                codes[place] = value;
                same(kernels, (&codes, len), stops, &|| format!("{value} at {place} of {len} after {run} escapes of {}", stops.escape));
            }
        }
    }
}

/// Checks runs of 1 to 6 escapes across each edge of `len` codes, and at
/// their end, of which an odd run leaves a code quoted past the end.
fn escape_runs(kernels: &dyn Kernels, stops: &Stops, len: usize) {
    for run in (1..=6).filter(|&r| r <= len) {
        for from in PLACES.into_iter().filter(|&p| p + run <= len) {
            let mut codes = vec![FILLER; len];
            codes[from..from + run].fill(stops.escape);
            for value in [FILLER, AHEAD, 3, 9, stops.escape] {
                if from + run < len {
                    codes[from + run] = value;
                }
                same(kernels, (&codes, len), stops, &|| format!("{run} escapes from {from} of {len}, then {value}"));
            }
        }
        let mut ending = vec![FILLER; len];
        ending[len - run..].fill(stops.escape);
        same(kernels, (&ending, len), stops, &|| format!("{len} ending in {run} escapes"));
    }
}
