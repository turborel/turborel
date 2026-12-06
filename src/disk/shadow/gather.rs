//! \[DESIGN\] A commit's granules copied from its side file into the file,
//! gathered before they are written (RULES.md D811, D3911). Past
//! FILES.MAX_OPEN a file is closed, synced if it was written, to open
//! another (D56). Read and written a run at a time, a commit at a bound of
//! one opened the side file and the file again at each run of 64 KiB, and
//! synced the file at each, so a database's close took far longer. The runs
//! are now read from the side file together, up to `GATHERED_BYTES`, then
//! written into the file together, so each is opened once for each
//! `GATHERED_BYTES` whatever the bound.

use super::GRANULE;
use super::runs::extends;
use super::side::{Side, offset};
use crate::disk::io::DiskFile;
use crate::error::Result;

/// \[DESIGN\] The most bytes of runs read from the side file before they are
/// written, 4 MiB, 64 runs of 64 KiB. One open and one sync of each file
/// for every 4 MiB is small against the write of 4 MiB on any disk a
/// server runs on, and it is the memory a commit holds beside its batch.
const GATHERED_BYTES: usize = 4 << 20;

/// Writes into `base` the granules numbered `numbers`, in order, that
/// `side` holds, each run of them next to each other as one write of at
/// most `RUN_BYTES` (RULES.md D811), the runs read up to `GATHERED_BYTES`
/// before they are written.
pub(super) fn write_runs(side: &Side, numbers: &[u64], base: &dyn DiskFile) -> Result<()> {
    let mut gathered: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut bytes = 0_usize;
    for &number in numbers {
        if !gathered.last().is_some_and(|(first, run)| run.is_empty() || extends(*first, run, number)) {
            if bytes >= GATHERED_BYTES {
                written(&mut gathered, base)?;
                bytes = 0;
            }
            gathered.push((number, Vec::new()));
        }
        let Some((first, run)) = gathered.last_mut() else { continue };
        let at = run.len();
        if at == 0 {
            *first = number;
        }
        run.resize(at.saturating_add(GRANULE), 0);
        if side.copy_held(number, 0, run.get_mut(at..).unwrap_or_default())? {
            bytes = bytes.saturating_add(GRANULE);
        } else {
            run.truncate(at);
        }
    }
    written(&mut gathered, base)
}

/// Writes the runs `gathered` into `base`, each from its first granule, and
/// empties it.
fn written(gathered: &mut Vec<(u64, Vec<u8>)>, base: &dyn DiskFile) -> Result<()> {
    for (first, run) in gathered.drain(..) {
        if !run.is_empty() {
            base.write_all_at(&run, offset(first))?;
        }
    }
    Ok(())
}
