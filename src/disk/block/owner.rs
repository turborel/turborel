//! \[DESIGN\] Whose log a block file is (RULES.md D1641). A block file's
//! header names a log stream and a database. A log stream is one log of a
//! database. Stream 0 is its one log today, and a later release gives each
//! range or each node's thread a stream of its own. The database is the
//! UUID it was given as it was made, kept in its catalog image.
//!
//! A log's segments carry its owner, and opening a log that knows whose it
//! is refuses a segment of another stream or another database, as one
//! copied in from elsewhere would be. A file of no log, as the catalog file
//! and the replication journal are, names none, all zeros, and is checked
//! by no one.
//!
//! ```text
//! owner: stream u64 | database 16 bytes
//! ```

use std::fmt;
use std::path::Path;

use crate::error::{Code, Result, SqlError};

/// The bytes of a database's id, a UUID's.
pub const DATABASE_ID_BYTES: usize = crate::value::types::uuid::UUID_OCTETS;
/// The bytes of a stream's number.
const STREAM_BYTES: usize = 8;
/// The bytes of an owner in a header.
pub const OWNER_BYTES: usize = STREAM_BYTES + DATABASE_ID_BYTES;
/// \[DESIGN\] The stream of a database's one log (RULES.md D1641).
pub const DATABASE_STREAM: u64 = 0;

/// \[DESIGN\] The log stream and database a block file belongs to, as the
/// module's documentation says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Owner {
    /// The log stream.
    pub stream: u64,
    /// The database's id.
    pub database: [u8; DATABASE_ID_BYTES],
}

impl Owner {
    /// The owner of no log, all zeros.
    pub const NONE: Owner = Owner { stream: 0, database: [0; DATABASE_ID_BYTES] };

    /// The one log of database `database`.
    pub fn log_of(database: [u8; DATABASE_ID_BYTES]) -> Owner {
        Owner { stream: DATABASE_STREAM, database }
    }

    /// It as a header holds it.
    pub fn to_bytes(self) -> [u8; OWNER_BYTES] {
        let mut out = [0; OWNER_BYTES];
        let (stream, database) = out.split_at_mut(STREAM_BYTES);
        stream.copy_from_slice(&self.stream.to_le_bytes());
        database.copy_from_slice(&self.database);
        out
    }

    /// The owner `bytes` begin with, if they hold one.
    pub fn from_bytes(bytes: &[u8]) -> Option<Owner> {
        let stream = bytes.get(..STREAM_BYTES).and_then(|b| <[u8; STREAM_BYTES]>::try_from(b).ok()).map(u64::from_le_bytes)?;
        let database = bytes.get(STREAM_BYTES..OWNER_BYTES).and_then(|b| <[u8; DATABASE_ID_BYTES]>::try_from(b).ok())?;
        Some(Owner { stream, database })
    }

    /// Refuses the file at `path`, of this owner, if it is not `expected`'s.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 naming the file, its owner and the one expected.
    pub fn check(self, expected: Owner, path: &Path) -> Result<()> {
        if self == expected {
            return Ok(());
        }
        Err(SqlError::new(
            Code::Corrupt,
            format!("[DESIGN] RULES.md D1641: {} is a segment of {self}, not of {expected}, so it is not opened", path.display()),
        ))
    }
}

impl fmt::Display for Owner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "log stream {} of database {}", self.stream, crate::value::types::uuid::text(&self.database))
    }
}

// Unit tests of an owner's bytes and check (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1641. An owner reads back as written,
    /// one cut short reads as none, and its text is its stream and its
    /// database's UUID.
    #[test]
    fn an_owner_reads_back_as_written() {
        let owner = Owner { stream: 7, database: [0xab; DATABASE_ID_BYTES] };
        assert_eq!(Owner::from_bytes(&owner.to_bytes()), Some(owner));
        assert_eq!(Owner::from_bytes(&owner.to_bytes()[..OWNER_BYTES - 1]), None);
        assert_eq!(Owner::NONE.to_bytes(), [0; OWNER_BYTES]);
        assert_eq!(Owner::log_of([1; DATABASE_ID_BYTES]).stream, DATABASE_STREAM);
        assert_eq!(owner.to_string(), "log stream 7 of database abababab-abab-abab-abab-abababababab");
    }

    /// Verifies: [DESIGN] RULES.md D1641. A file of another stream, or of
    /// another database, is refused with SQLCODE -916 naming both owners;
    /// one of the owner expected passes.
    #[test]
    fn a_file_of_another_owner_is_refused() {
        let ours = Owner::log_of([1; DATABASE_ID_BYTES]);
        let path = Path::new("segment-0000000003.log");
        assert!(ours.check(ours, path).is_ok());
        for other in [Owner { stream: 1, ..ours }, Owner::log_of([2; DATABASE_ID_BYTES])] {
            let refused = other.check(ours, path).unwrap_err();
            assert_eq!(refused.code, Code::Corrupt);
            assert!(refused.msg.contains("segment-0000000003.log") && refused.msg.contains(&ours.to_string()), "{}", refused.msg);
        }
    }
}
