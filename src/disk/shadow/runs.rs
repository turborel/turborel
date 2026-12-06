//! \[DESIGN\] The runs of granules a shadowed file's batch is ended in, and
//! whose runs a commit writes, gathered first (`gather.rs`, RULES.md D811,
//! D3911, see `disk/shadow.rs`).

use super::GRANULE;
use super::file::Sealed;
use super::side::Op;

/// \[DESIGN\] The most bytes of granules one op closing a side file, and
/// one write of a commit, carries (RULES.md D811). Granules next to each
/// other go as one run, not as one op, one frame and one write each. The
/// value was chosen by the measured sweep D811 records.
pub(super) const RUN_BYTES: usize = 1 << 16;

/// What ends a batch's side file before its commit block. That is the
/// granules a cut made stale, then those held, newer than either, in runs,
/// then the limit and the size.
pub(super) fn closing_ops(sealed: &Sealed) -> Vec<Op> {
    let side = &sealed.side;
    let mut last: Vec<Op> = side.stale.keys().map(|number| Op::Stale(*number)).collect();
    let mut kept: Vec<(&u64, &Vec<u8>)> = side.held.iter().collect();
    kept.sort_unstable_by_key(|(number, _)| **number);
    let mut run: Option<(u64, Vec<u8>)> = None;
    for (&number, content) in kept {
        if let Some((first, bytes)) = run.as_mut()
            && extends(*first, bytes, number)
        {
            bytes.extend_from_slice(content);
            continue;
        }
        last.extend(run.take().map(|(first, bytes)| Op::Granule(first, bytes)));
        run = Some((number, content.clone()));
    }
    last.extend(run.map(|(first, bytes)| Op::Granule(first, bytes)));
    last.extend([Op::Limit(side.limit), Op::Size(sealed.size)]);
    last
}

/// \[DESIGN\] Whether granule `number` extends the run of `bytes` from
/// granule `first` (RULES.md D811). It does if it is the next one and the
/// run is still short of `RUN_BYTES`.
pub(super) fn extends(first: u64, bytes: &[u8], number: u64) -> bool {
    let next = u64::try_from(bytes.len().checked_div(GRANULE).unwrap_or_default()).ok().and_then(|count| first.checked_add(count));
    next == Some(number) && bytes.len() < RUN_BYTES
}
