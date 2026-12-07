//! \[EXTENSION\] The fingerprint of what every range of a spanning
//! database holds alike (RULES.md D4241). Two ranges whose definitions,
//! privileges, users and roles are the same have the same fingerprint,
//! whatever each drew of its sequence generators, the database settings
//! its node was given, or the statements it logged, as those are each
//! range's own. It is the XXH3 hash of the image of those parts alone, in
//! the layout the module above writes, so it is cheap to send and to
//! compare where the whole image would not be.

use super::Snapshot;
use crate::hash::xxhash::xxh3_64;

impl Snapshot {
    /// \[EXTENSION\] Its fingerprint, as the module's documentation
    /// describes it (RULES.md D4241).
    pub(in crate::db) fn fingerprint(mut self) -> u64 {
        self.epochs = 0;
        self.counters.clear();
        self.settings.clear();
        self.statement_logs.1.clear();
        let mut out = Vec::new();
        self.put(&mut out);
        self.put_later(&mut out);
        xxh3_64(&out)
    }
}
