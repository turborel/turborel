//! \[DESIGN\] The features a file declares (RULES.md D1640). A block file's
//! header, a pager file's header, a catalog image and every object of a
//! store carry two sets of feature bits, each a u64. The first says what a
//! reader must know to read the file at all. A reader refuses a file that
//! requires a bit it does not know, naming the file and the bit, as it
//! refuses a version it does not know. The second says what the writer
//! used that a reader may ignore, and a bit of it a reader does not know
//! is passed over.
//!
//! So a later release adds a record kind, a file or a field behind a bit,
//! and the format's version stays 1 (VERSIONING.md). A release reading a
//! file that needs none of what it lacks reads it, and one reading a file
//! that needs something it lacks says so, before it reads a byte wrongly.
//!
//! ```text
//! features: requires u64 | optional u64
//! ```
//!
//! Both are little-endian. This release writes both as 0 but for a
//! store's manifest of a space whose commits a journal acknowledges
//! (`STORE_JOURNALED`), so the bits each other kind of file knows are 0
//! below.

use crate::error::{Code, Result, SqlError};

/// The bytes the two sets take, where a format keeps them.
pub const FEATURES_BYTES: usize = 16;
/// The bytes of one set.
const SET_BYTES: usize = 8;

/// \[DESIGN\] The required bits a block file's header may set that this
/// release knows (RULES.md D1640). None yet.
pub const BLOCK_KNOWS: u64 = 0;
/// \[DESIGN\] The required bits a pager file's header may set that this
/// release knows. None yet.
pub const PAGER_KNOWS: u64 = 0;
/// \[DESIGN\] The required bits a catalog image may set that this release
/// knows. None yet.
pub const IMAGE_KNOWS: u64 = 0;
/// \[DESIGN\] The required bit of a store's manifest written while a
/// local journal acknowledges the space's commits, which names the
/// journal and the position it covers (RULES.md D3592). A release that
/// does not know it refuses the manifest, rather than open the space
/// without the commits the journal holds.
pub const STORE_JOURNALED: u64 = 1;
/// \[DESIGN\] The required bits a store's object may set that this release
/// knows, the journal's alone.
pub const STORE_KNOWS: u64 = STORE_JOURNALED;

/// \[DESIGN\] The features a file declares, as the module's documentation
/// says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Features {
    /// The bits a reader must know to read the file.
    pub requires: u64,
    /// The bits a reader may ignore.
    pub optional: u64,
}

impl Features {
    /// No feature, as this release writes every file.
    pub const NONE: Features = Features { requires: 0, optional: 0 };

    /// The two sets as they are written.
    pub fn to_bytes(self) -> [u8; FEATURES_BYTES] {
        let mut out = [0; FEATURES_BYTES];
        let (requires, optional) = out.split_at_mut(SET_BYTES);
        requires.copy_from_slice(&self.requires.to_le_bytes());
        optional.copy_from_slice(&self.optional.to_le_bytes());
        out
    }

    /// The sets `bytes` begin with, if they hold both.
    pub fn from_bytes(bytes: &[u8]) -> Option<Features> {
        let word = |at: usize| bytes.get(at..at.checked_add(SET_BYTES)?).and_then(|b| <[u8; SET_BYTES]>::try_from(b).ok());
        Some(Features { requires: u64::from_le_bytes(word(0)?), optional: u64::from_le_bytes(word(SET_BYTES)?) })
    }

    /// The lowest bit the file requires that `knows` lacks, if any.
    pub fn unknown(self, knows: u64) -> Option<u32> {
        let unknown = self.requires & !knows;
        (unknown != 0).then(|| unknown.trailing_zeros())
    }

    /// Refuses `file`, named so in the message, if it requires a bit
    /// `knows` lacks. A bit of its optional set is never refused.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 naming the file and the lowest unknown bit.
    pub fn check(self, knows: u64, file: &str) -> Result<()> {
        match self.unknown(knows) {
            None => Ok(()),
            Some(bit) => Err(SqlError::new(
                Code::Corrupt,
                format!(
                    "[DESIGN] RULES.md D1640: {file} requires feature bit {bit}, which this release does not know; it was written by a later release"
                ),
            )),
        }
    }
}

// Unit tests of the sets and their check (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1640. The two sets read back as
    /// written, in their place, and a field cut short reads as none.
    #[test]
    fn features_read_back_as_written() {
        let features = Features { requires: 1 << 40 | 3, optional: u64::MAX };
        let bytes = features.to_bytes();
        assert_eq!(bytes[..8], (1_u64 << 40 | 3).to_le_bytes());
        assert_eq!(Features::from_bytes(&bytes), Some(features));
        assert_eq!(Features::from_bytes(&bytes[..15]), None);
        assert_eq!(Features::NONE.to_bytes(), [0; FEATURES_BYTES]);
    }

    /// Verifies: [DESIGN] RULES.md D1640. A file requiring a bit the
    /// reader does not know is refused with SQLCODE -916, the message
    /// naming the file and the lowest such bit. A known bit, and any bit
    /// of the optional set, pass. MC/DC of the one decision, a required
    /// bit unknown against none.
    #[test]
    fn an_unknown_required_bit_is_refused_and_an_optional_one_ignored() {
        let refused = Features { requires: 1 << 5 | 1 << 9, optional: 0 }.check(1 << 5, "f.log").unwrap_err();
        assert_eq!(refused.code, Code::Corrupt);
        assert!(refused.msg.contains("f.log") && refused.msg.contains("bit 9"), "{}", refused.msg);
        assert_eq!(Features { requires: 1 << 5, optional: 0 }.check(1 << 5, "f").map_err(|e| e.code), Ok(()));
        assert_eq!(Features { requires: 0, optional: u64::MAX }.check(0, "f").map_err(|e| e.code), Ok(()));
        assert_eq!(Features { requires: 1 << 63, optional: 0 }.unknown(BLOCK_KNOWS), Some(63));
        assert_eq!(Features::NONE.unknown(0), None);
    }
}
