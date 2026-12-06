//! \[DESIGN\] The runs of granules a shadowed file's batch is ended and
//! committed in (RULES.md D811, see `disk/shadow.rs`).

use super::GRANULE;
use super::file::Sealed;
use super::side::{Op, Side, offset};
use crate::disk::io::DiskFile;
use crate::error::Result;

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
fn extends(first: u64, bytes: &[u8], number: u64) -> bool {
    let next = u64::try_from(bytes.len().checked_div(GRANULE).unwrap_or_default()).ok().and_then(|count| first.checked_add(count));
    next == Some(number) && bytes.len() < RUN_BYTES
}

/// Writes into `base` the granules numbered `numbers`, in order, that
/// `side` holds, each run of them next to each other as one write of at
/// most `RUN_BYTES` (RULES.md D811).
pub(super) fn write_runs(side: &Side, numbers: &[u64], base: &dyn DiskFile) -> Result<()> {
    let mut run: Vec<u8> = Vec::new();
    let mut first = 0_u64;
    for &number in numbers {
        if !run.is_empty() && !extends(first, &run, number) {
            base.write_all_at(&run, offset(first))?;
            run.clear();
        }
        let at = run.len();
        run.resize(at.saturating_add(GRANULE), 0);
        let found = side.copy_held(number, 0, run.get_mut(at..).unwrap_or_default())?;
        if !found {
            run.truncate(at);
        } else if at == 0 {
            first = number;
        }
    }
    if run.is_empty() { Ok(()) } else { base.write_all_at(&run, offset(first)) }
}
