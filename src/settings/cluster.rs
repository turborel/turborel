//! \[EXTENSION\] How much a transaction sends another range in one message
//! (RULES.md D3775). The changes it writes there, and the keys its joins
//! probe there, go in batches, each one message and its answer. A batch
//! ends at CLUSTER.BATCH_BYTES of rows or CLUSTER.BATCH_CHANGES changes or
//! keys, whichever comes first, and at the statement's end.

use super::builtin::{SESSION, at_least, defined, whole};
use super::{Definition, Key};

/// CLUSTER.BATCH_BYTES, after STORAGE.FENCE_CHECK_MS.
pub const CLUSTER_BATCH_BYTES: Key = Key(117);
/// CLUSTER.BATCH_CHANGES.
pub const CLUSTER_BATCH_CHANGES: Key = Key(118);

/// \[DESIGN\] The default of CLUSTER.BATCH_BYTES, a mebibyte. A branch has
/// one message in flight on its link, so a batch of `b` octets moves in a
/// round trip `r` and `b / w` on a link of bandwidth `w`, and the link is
/// busy `b / (b + r w)` of the time. Its product `r w` is the link's
/// bandwidth-delay product, and a batch of nine times it keeps the link
/// busy nine tenths of the time [Jacobson and Karels, "Congestion
/// Avoidance and Control", SIGCOMM 1988]. Between hosts of one data center,
/// at ten gigabits a second and a round trip of a tenth of a millisecond,
/// the product is 125,000 octets, and nine times it is about a mebibyte. A
/// slower or longer link wants more, which is why it is a setting, and a
/// sweep of batch sizes under injected delay on the in-repository bench
/// shows where the time of a statement writing on another range stops
/// falling.
const BATCH_BYTES: i128 = 1 << 20_i32;

/// \[DESIGN\] The default of CLUSTER.BATCH_CHANGES. A change of a narrow row,
/// its kind, its id and a few numbers, takes about 64 octets on the link,
/// so a mebibyte holds 16,384 of them (the bytes shifted down by six).
/// The bound keeps a batch of many small changes as large as BATCH_BYTES
/// makes one of wide rows, and no larger, as the range applies and undoes
/// a batch whole. The sweep of the in-repository bench, its messages
/// delayed a tenth of a millisecond, one and ten, finds the time of an
/// insert on another range stops falling at this batch or below it, and a
/// batch past the fall costs nothing more.
const BATCH_CHANGES: i128 = BATCH_BYTES >> 6_i32;

/// The settings of a batch to another range, in the order of their keys.
pub(super) fn definitions() -> [Definition; 2] {
    [
        defined(
            ("CLUSTER.BATCH_BYTES", at_least(1), whole(BATCH_BYTES)),
            SESSION,
            "The most octets of rows a transaction sends another range in one message, of the changes it writes there or the keys its joins probe there; a batch ends at this or CLUSTER.BATCH_CHANGES, whichever comes first, and at its statement's end. The default keeps a link between hosts of one data center busy; a link of a longer round trip or more bandwidth wants more, its bandwidth times its round trip times nine.",
        ),
        defined(
            ("CLUSTER.BATCH_CHANGES", at_least(1), whole(BATCH_CHANGES)),
            SESSION,
            "The most changes, or keys probed, a transaction sends another range in one message; a batch ends at this or CLUSTER.BATCH_BYTES, whichever comes first. The default holds as many narrow rows as CLUSTER.BATCH_BYTES holds octets of them.",
        ),
    ]
}
