//! \[DESIGN\] RULES.md D36. The values the settings taken as what reads
//! them starts (`Effect::Start`) had as it started. So a change that waits
//! for a restart says so where settings are shown. Which settings are read
//! as a database is made or opened is here too (`read_as_opened`).

use std::sync::Mutex;

use super::{Definition, Effect};
use crate::sync::lock_builtin;
use crate::value::Value;

/// The name of STORAGE.ENCODINGS, the encodings files are written through.
pub(crate) const ENCODINGS_NAME: &str = "STORAGE.ENCODINGS";
/// The name of STORAGE.CHECKSUM_KEY, the key keyed checksums use.
pub(crate) const CHECKSUM_KEY_NAME: &str = "STORAGE.CHECKSUM_KEY";
/// The name of MEMORY.BUDGET_BYTES, the memory budget.
pub(crate) const BUDGET_BYTES_NAME: &str = "MEMORY.BUDGET_BYTES";
/// The name of STORAGE.POOL_BYTES, the buffer pool's size, made of it as
/// the database opens and moved with it after (RULES.md D2521).
const POOL_BYTES_NAME: &str = "STORAGE.POOL_BYTES";
/// The name of STORAGE.CACHE_BYTES, a store's cache's size, as the pool's.
const CACHE_BYTES_NAME: &str = "STORAGE.CACHE_BYTES";

/// The settings read as a database is made or opened that are neither
/// fixed at creation nor taken at a start (`read_as_opened`).
const OPENED: [&str; 5] = [ENCODINGS_NAME, CHECKSUM_KEY_NAME, BUDGET_BYTES_NAME, POOL_BYTES_NAME, CACHE_BYTES_NAME];

/// \[DESIGN\] Whether a setting's value is read as a database is created or opened, so it is set before (RULES.md D36). These are
/// the settings fixed at creation or taken at the next start, and the formats of its files. A database made takes STORAGE.ENCODINGS
/// and STORAGE.CHECKSUM_KEY for its first files, and one opened for what it writes from then on (D48). The buffer pool is reserved
/// of MEMORY.BUDGET_BYTES, and it and a store's cache are made of their sizes (D2521).
pub fn read_as_opened(definition: &Definition) -> bool {
    matches!(definition.effect, Effect::Creation | Effect::Start) || OPENED.contains(&definition.name.as_str())
}

/// The values settings had as what reads them started, by name. A
/// database's snapshots of its definitions share them, because what
/// started holds them whatever the definitions become. They are never
/// kept, because nothing started is once the database is closed.
#[derive(Debug, Default)]
pub struct Started(Mutex<Vec<(String, Value)>>);

impl Started {
    /// Records `value` as the one the setting `name` was started with,
    /// over any recorded before.
    pub fn record(&self, name: &str, value: Value) {
        let mut all = lock_builtin(&self.0);
        all.retain(|(n, _)| n != name);
        all.push((name.to_owned(), value));
    }

    /// The value the setting `name` was started with, if what reads it
    /// started.
    pub fn get(&self, name: &str) -> Option<Value> {
        lock_builtin(&self.0).iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    }
}
