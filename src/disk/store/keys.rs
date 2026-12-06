//! \[DESIGN\] The names of a store's objects (RULES.md D1532). A space is
//! the objects of one database's directory, named by its path. Each part
//! of the path is kept as it is if it is letters, digits, `.` and `_`, and
//! any other byte is written as `-` and two upper-case hexadecimal digits.
//! So a part written never holds `-` but before two digits, and the
//! markers that follow a space, `-` and one letter, are never a part.
//!
//! ```text
//! <space>/-m/<seq>                 a manifest, the space's state
//! <space>/-c/<file>/<chunk>.<ver>  a chunk of a file's bytes
//! <space>/-l/<file>/<leaf>.<ver>   a leaf, naming a run of chunks
//! <space>/-t/<file>/<ver>          a root, naming a large file's leaves
//! <space>/-k/<through>.<seq>       a checkpoint, its manifest and image
//! <space>/-p                       what a copy branched from
//! <space>/-s                       the mark of a copy settled
//! <space>/-d                       the mark of a space being removed
//! <space>/-r                       the mark of a restore into the space
//! <space>/-b                       the parent's records a copy holds
//! <space>/-i                       a restore in place decided
//! <space>/-j                       the records a restore in place holds
//! ```
//!
//! Numbers are hexadecimal, sequences and versions of 16 digits so they
//! sort as they rise.

use std::path::{Component, Path};

/// The marker of a space's manifests.
pub(super) const MANIFESTS: &str = "-m";
/// The marker of a space's chunks.
const CHUNKS: &str = "-c";
/// The marker of a space's leaves.
const LEAVES: &str = "-l";
/// The marker of a space's roots.
const ROOTS: &str = "-t";
/// The marker of a space's checkpoints.
pub(super) const CHECKPOINTS: &str = "-k";
/// The object naming what a copy branched from.
pub(super) const DESCRIPTOR: &str = "-p";
/// The object marking a copy settled.
pub(super) const SETTLED: &str = "-s";
/// The object marking a space being removed.
pub(super) const DROPPING: &str = "-d";
/// The object marking a space a restore is making (RULES.md D3591).
pub(super) const RESTORING: &str = "-r";
/// The object of the parent's records a copy is recovered with.
pub(super) const BRANCH_LOG: &str = "-b";
/// \[EXTENSION\] The object naming a restore in place decided (RULES.md
/// D3752).
pub(super) const INTENT: &str = "-i";
/// \[EXTENSION\] The object of the records a restore in place is
/// recovered with (RULES.md D3752).
pub(super) const RESTORE_LOG: &str = "-j";
/// The part a space at the root of the paths is named by.
const ROOT_PART: &str = "-z";
/// What begins a byte written in hexadecimal.
const ESCAPE: char = '-';
/// The radix of a byte written so.
const HEX: u32 = 16;
/// The bits of one of its digits.
const NIBBLE: u8 = 4;
/// The low digit's bits.
const LOW_NIBBLE: u8 = 0x0f;
/// \[DESIGN\] The bits of a version that count the objects of one claim,
/// 40, so a claim puts 2^40 objects, 64 PiB of chunks, before its count is
/// spent. The claim's epoch is in the 24 above them (RULES.md D1534,
/// D1630).
pub(super) const COUNTER_BITS: u32 = 40;
/// \[DESIGN\] The last count a claim gives, 2^40 - 1.
pub(super) const LAST_COUNT: u64 = (1 << COUNTER_BITS) - 1;
/// \[DESIGN\] The last epoch a space is claimed in, 2^24 - 1, the most the
/// bits above the count hold.
pub(super) const LAST_EPOCH: u32 = u32::MAX >> (COUNTER_BITS - u32::BITS);

/// The part `part` is written as.
fn escaped(part: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'.';
    let whole_dots = part.bytes().all(|b| b == b'.');
    let mut out = String::with_capacity(part.len());
    for b in part.bytes() {
        if plain(b) && !whole_dots {
            out.push(char::from(b));
        } else {
            out.push(ESCAPE);
            let digit = |d: u8| char::from_digit(u32::from(d), HEX).map_or('0', |c| c.to_ascii_uppercase());
            out.extend([digit(b >> NIBBLE), digit(b & LOW_NIBBLE)]);
        }
    }
    out
}

/// \[DESIGN\] The name of the space of directory `dir`, the prefix of
/// its objects in the store (RULES.md D1532).
pub fn space_name(dir: &Path) -> String {
    let parts: Vec<String> = dir
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(escaped(&s.to_string_lossy())),
            Component::Prefix(p) => Some(escaped(&p.as_os_str().to_string_lossy())),
            Component::ParentDir => Some(escaped("..")),
            Component::RootDir | Component::CurDir => None,
        })
        .collect();
    if parts.is_empty() { ROOT_PART.to_owned() } else { parts.join("/") }
}

/// \[DESIGN\] A version, the claim's epoch and a count within it, each at
/// most its last (`LAST_EPOCH`, `LAST_COUNT`), which the claim and its
/// counter keep to.
pub(super) fn version(epoch: u32, count: u64) -> u64 {
    u64::from(epoch).wrapping_shl(COUNTER_BITS) | (count & LAST_COUNT)
}

/// The prefix of a space's manifests.
pub(super) fn manifests(space: &str) -> String {
    format!("{space}/{MANIFESTS}/")
}

/// The name of manifest `seq` of `space`.
pub(super) fn manifest(space: &str, seq: u64) -> String {
    format!("{space}/{MANIFESTS}/{seq:016x}")
}

/// The sequence number a manifest's name ends in.
pub(super) fn seq_of(name: &str) -> Option<u64> {
    name.rsplit('/').next().and_then(|n| u64::from_str_radix(n, 16).ok())
}

/// The kind of object a file's tree is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// A chunk of bytes.
    Chunk,
    /// A leaf.
    Leaf,
    /// A root.
    Root,
}

/// \[DESIGN\] Where the objects of one file of one space are, its origin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Origin {
    /// The space's name.
    pub(crate) space: String,
    /// The file's number in it.
    pub(crate) file: u64,
}

impl Origin {
    /// The name of the object of `kind` at `index` of version `ver`.
    pub(super) fn key(&self, kind: Kind, index: u64, ver: u64) -> String {
        let (space, file) = (&self.space, self.file);
        match kind {
            Kind::Chunk => format!("{space}/{CHUNKS}/{file:x}/{index:x}.{ver:016x}"),
            Kind::Leaf => format!("{space}/{LEAVES}/{file:x}/{index:x}.{ver:016x}"),
            Kind::Root => format!("{space}/{ROOTS}/{file:x}/{ver:016x}"),
        }
    }
}

/// The prefixes of a space's objects of a file's trees, for a sweep.
pub(super) fn tree_prefixes(space: &str) -> [String; 3] {
    [format!("{space}/{CHUNKS}/"), format!("{space}/{LEAVES}/"), format!("{space}/{ROOTS}/")]
}

/// The file, place and version a tree object's name `name` of space
/// `space` holds, and its kind.
pub(super) fn parse_tree(space: &str, name: &str) -> Option<(Kind, u64, u64, u64)> {
    let rest = name.strip_prefix(space)?.strip_prefix('/')?;
    let mut parts = rest.split('/');
    let kind = match parts.next()? {
        CHUNKS => Kind::Chunk,
        LEAVES => Kind::Leaf,
        ROOTS => Kind::Root,
        _ => return None,
    };
    let file = u64::from_str_radix(parts.next()?, 16).ok()?;
    let last = parts.next()?;
    let (index, ver) = match kind {
        Kind::Root => (0, last),
        Kind::Chunk | Kind::Leaf => {
            let (index, ver) = last.split_once('.')?;
            (u64::from_str_radix(index, 16).ok()?, ver)
        }
    };
    Some((kind, file, index, u64::from_str_radix(ver, 16).ok()?))
}

/// The name of the checkpoint of `space` through `through`, kept as of
/// manifest `seq`. Two checkpoints through one position, with no record
/// between, are two objects, as each names its own manifest.
pub(super) fn checkpoint(space: &str, through: u64, seq: u64) -> String {
    format!("{space}/{CHECKPOINTS}/{through:016x}.{seq:016x}")
}

/// The position and manifest a checkpoint's name ends in.
pub(super) fn checkpoint_of(name: &str) -> Option<(u64, u64)> {
    let (through, seq) = name.rsplit('/').next()?.split_once('.')?;
    Some((u64::from_str_radix(through, 16).ok()?, u64::from_str_radix(seq, 16).ok()?))
}

/// The name of object `marker` of `space`, its descriptor or settled mark.
pub(super) fn marked(space: &str, marker: &str) -> String {
    format!("{space}/{marker}")
}

// Unit tests of the names (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1532. A path's parts are kept but for
    /// bytes other than letters, digits, `.` and `_`, which are written in
    /// hexadecimal after `-`. A part of dots alone is written whole, and
    /// the root is a space of its own name.
    #[test]
    fn paths_are_written_as_object_names() {
        assert_eq!(space_name(Path::new("/srv/db.1/x_y")), "srv/db.1/x_y");
        assert_eq!(space_name(Path::new("a b/c-d")), "a-20b/c-2Dd");
        assert_eq!(space_name(Path::new("a/../b")), "a/-2E-2E/b");
        assert_eq!(space_name(Path::new("/")), "-z");
        crate::backup::target::check_name(&space_name(Path::new("/a b/c-d/..x"))).unwrap();
    }

    /// Verifies: [DESIGN] RULES.md D1532, D1534, D1630. A version is its
    /// epoch above its count of 40 bits, and names end in numbers that sort
    /// as they rise, to the last epoch's last count.
    #[test]
    fn versions_and_names_sort_as_they_rise() {
        assert_eq!(version(3, 7), (3_u64 << 40_u32) | 7);
        assert!(version(2, u64::from(u32::MAX)) < version(2, 1 << 32), "a count past 32 bits");
        assert!(version(2, LAST_COUNT) < version(3, 0));
        assert_eq!((LAST_EPOCH, version(LAST_EPOCH, LAST_COUNT)), ((1_u32 << 24_u32) - 1, u64::MAX));
        let origin = Origin { space: "s".into(), file: 10 };
        assert_eq!(origin.key(Kind::Chunk, 255, 1), "s/-c/a/ff.0000000000000001");
        assert_eq!(origin.key(Kind::Root, 0, 2), "s/-t/a/0000000000000002");
        assert_eq!(seq_of(&manifest("s", 31)), Some(31));
        assert!(manifest("s", 9) < manifest("s", 10));
        assert_eq!(parse_tree("s", &origin.key(Kind::Chunk, 255, 1)), Some((Kind::Chunk, 10, 255, 1)));
        assert_eq!(parse_tree("s", &origin.key(Kind::Root, 0, 2)), Some((Kind::Root, 10, 0, 2)));
        assert_eq!(parse_tree("s", "s/-m/1"), None);
    }
}
