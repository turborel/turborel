//! \[DESIGN\] What a database tells of STORAGE.MAX_BYTES bounding the files
//! it grows on its own, apart from any change a session asks for (RULES.md
//! D3420 to D3424), as an event (`Event::StorageBound`).

/// \[DESIGN\] Where STORAGE.MAX_BYTES bound what a node grows on its own
/// (`Event::StorageBound`). Each is a warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageBound {
    /// A write that would grow a spill file, or a state transfer's staged
    /// file, past the room the limit leaves was refused with SQLSTATE
    /// 53100 (RULES.md D3422, D3423). The statement, the recovery or the
    /// replay that spilled fails with it, and a state transfer waits. Told
    /// at most once a minute.
    Refused {
        /// The file the write was to.
        file: String,
        /// The bytes the database's files held.
        used: u64,
        /// STORAGE.MAX_BYTES.
        max: u64,
    },
    /// Retention keeps `kept` bytes of the log before the last checkpoint,
    /// less than the `asked` REPLICATION.RETAIN_BYTES, as the room the
    /// limit leaves free holds it (RULES.md D3421, D3926). A member behind by more takes a
    /// state transfer. Told as the bound first bites, and again as it
    /// changes.
    Retained {
        /// The bytes retention keeps.
        kept: u64,
        /// REPLICATION.RETAIN_BYTES.
        asked: u64,
        /// STORAGE.MAX_BYTES.
        max: u64,
    },
}
