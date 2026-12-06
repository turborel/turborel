//! \[DESIGN\] The records of a space's journal (RULES.md D3592). A sync
//! of a file appends the file's chunks written since its last record, its
//! size, and the least size it was cut to meanwhile. A change of the
//! space's directories and files, a file made, renamed or removed, is
//! appended as the whole list of them before the next record, so a replay
//! knows each file a later record names by its number.
//!
//! ```text
//! record: kind u8, then
//!   names (1): next file u64, dirs u32, each path (str),
//!              files u32, each path (str), number u64
//!   write (2): file u64, cut (0 or 1, then the least size u64), size u64,
//!              chunks u32, each chunk u64, bytes (bytes)
//! ```
//!
//! The file log a journal is kept in checks each record by its own digest,
//! so a record here holds none.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::bytes::{Put, Reader, count_of};
use crate::error::Result;

/// The code of a record of the space's names.
const NAMES: u8 = 1;
/// The code of a record of a file's writes.
const WRITE: u8 = 2;

/// \[DESIGN\] A space's directories and files, by their paths within it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Names {
    /// The number the next file made takes.
    pub(crate) next_file: u64,
    /// Its directories.
    pub(crate) dirs: BTreeSet<PathBuf>,
    /// Its files, each by its number.
    pub(crate) files: BTreeMap<PathBuf, u64>,
}

/// \[DESIGN\] What a sync of one file appends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Write {
    /// The file's number.
    pub(crate) file: u64,
    /// The least size it was cut to since its last record, if it was.
    pub(crate) cut: Option<u64>,
    /// Its size.
    pub(crate) size: u64,
    /// The chunks written since, each whole up to the size.
    pub(crate) chunks: Vec<(u64, Vec<u8>)>,
}

/// \[DESIGN\] A record of a journal, as the module says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Record {
    /// The space's names.
    Names(Names),
    /// A file's writes.
    Write(Write),
}

/// A path as a record writes it.
fn path_str(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Record {
    /// It, as appended.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Record::Names(names) => {
                out.put_u8(NAMES);
                out.put_u64(names.next_file);
                out.put_u32(count_of(names.dirs.len()));
                names.dirs.iter().for_each(|d| out.put_str(&path_str(d)));
                out.put_u32(count_of(names.files.len()));
                for (path, number) in &names.files {
                    out.put_str(&path_str(path));
                    out.put_u64(*number);
                }
            }
            Record::Write(write) => {
                out.put_u8(WRITE);
                out.put_u64(write.file);
                match write.cut {
                    Some(least) => {
                        out.put_u8(1);
                        out.put_u64(least);
                    }
                    None => out.put_u8(0),
                }
                out.put_u64(write.size);
                out.put_u32(count_of(write.chunks.len()));
                for (chunk, bytes) in &write.chunks {
                    out.put_u64(*chunk);
                    out.put_bytes(bytes);
                }
            }
        }
        out
    }

    /// The record `bytes` hold.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if they are of no record.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Record> {
        let mut r = Reader::new(bytes, "store journal record");
        let record = match r.u8()? {
            NAMES => {
                let next_file = r.u64()?;
                let dirs = (0..r.u32()?).map(|_| r.str().map(PathBuf::from)).collect::<Result<_>>()?;
                let files = (0..r.u32()?).map(|_| Ok((PathBuf::from(r.str()?), r.u64()?))).collect::<Result<_>>()?;
                Record::Names(Names { next_file, dirs, files })
            }
            WRITE => {
                let file = r.u64()?;
                let cut = match r.u8()? {
                    0 => None,
                    1 => Some(r.u64()?),
                    _ => return Err(r.corrupt("a write's cut is neither none nor a size")),
                };
                let size = r.u64()?;
                let chunks = (0..r.u32()?).map(|_| Ok((r.u64()?, r.bytes()?.to_vec()))).collect::<Result<_>>()?;
                Record::Write(Write { file, cut, size, chunks })
            }
            _ => return Err(r.corrupt("a record is of no known kind")),
        };
        r.finish()?;
        Ok(record)
    }
}

// Unit tests of the records (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D3592. A record of names and one of a
    /// file's writes, cut and not, read back as written, and bytes of no
    /// known kind, or a cut of no known form, are refused with SQLCODE
    /// -916.
    #[test]
    fn journal_records_read_back() {
        let names = Record::Names(Names {
            next_file: 4,
            dirs: [PathBuf::from("log")].into_iter().collect(),
            files: [(PathBuf::from("log/a"), 3), (PathBuf::from("data"), 1)].into_iter().collect(),
        });
        assert_eq!(Record::decode(&names.encode()).unwrap(), names);
        for cut in [None, Some(9)] {
            let write = Record::Write(Write { file: 3, cut, size: 70_000, chunks: vec![(0, vec![1; 9]), (1, vec![2; 3])] });
            assert_eq!(Record::decode(&write.encode()).unwrap(), write);
        }
        assert_eq!(Record::decode(&[9]).unwrap_err().code, crate::error::Code::Corrupt);
        let mut bad = vec![WRITE];
        bad.put_u64(1);
        bad.put_u8(5);
        assert_eq!(Record::decode(&bad).unwrap_err().code, crate::error::Code::Corrupt);
    }
}
