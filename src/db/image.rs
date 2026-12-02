//! \[DESIGN\] An image of a database as of a checkpoint (RULES.md D25),
//! which its catalog store records (`db/stores.rs`).
//!
//! It holds its definitions as they are, not every one made
//! (`db/snapshot.rs`), so it is as large as they are, whatever made them.
//! It holds each table's and index's locator, and the log position the
//! checkpoint holds every change before (`through`). It holds the
//! position of the first record of the oldest transaction open then
//! (`start`), from which recovery reads the log. It holds the highest
//! transaction id or timestamp given, and the wall time of the last commit
//! (RULES.md D164). It holds the covered timestamp, below which every
//! commit it holds is read, with the timestamps past it that the abort
//! records it holds name (`txn/followed/covered.rs`, RULES.md D1503). A
//! primary's is its stable timestamp, which every commit then had reached,
//! and none past it. It holds the highest commit timestamp a version it
//! holds may carry, which a following database's own transaction ids do
//! not raise, so its store of older row versions begins its next life past
//! it (RULES.md D1546, D1607).
//!
//! `clean` says the database was closed there, so nothing has changed
//! since. If the log ends there, it is reopened with nothing replayed
//! (`db/files.rs`). A database opened records its image again, not clean,
//! before anything else runs.
//!
//! ```text
//! image:  format u8 (IMAGE_FORMAT), clean u8 (0 or 1), through u64,
//!         start u64, highest u64, wall i64, covered u64, stamped u64,
//!         above u32, each u64, snapshot (`db/snapshot.rs`),
//!         tables u32, each auth (str), ident (str), generation u32,
//!           locator (bytes),
//!         indexes u32, each name (str), its table's generation u32,
//!           locator (bytes),
//!         sign-ins u32, each user (str), way u8
//! ```
//!
//! \[EXTENSION\] How each user whose way is kept signs in comes last, so an
//! image written before there were any ends before it and reads whole,
//! each of its users signing in as its verifier says (`db/users/sign_in.rs`,
//! RULES.md D2731).
//!
//! Fields are written through `bytes.rs`: integers little-endian, strings
//! and bytes after their length.

use super::snapshot::Snapshot;
use crate::bytes::{Put, Reader, count_of, fits};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::log::Lsn;
use crate::txn::Covered;
use crate::value::types::TypeRegistry;

/// The format of an image.
pub const IMAGE_FORMAT: u8 = 1;
/// Where an image's `through` lies in its bytes, after its format and
/// clean flag.
const THROUGH: std::ops::Range<usize> = 2..10;
/// Where its `highest` lies, after `through` and `start`.
const HIGHEST: std::ops::Range<usize> = 18..26;
/// Where the covered timestamp is in an image's bytes, after the wall time.
const COVERED: std::ops::Range<usize> = 34..42;
/// Where the highest commit timestamp a version may carry is, after the
/// covered timestamp.
const STAMPED: std::ops::Range<usize> = 42..50;

/// \[DESIGN\] A database as of a checkpoint.
#[derive(Debug, Clone, Default)]
pub(super) struct Image {
    /// Whether it was closed there.
    pub(super) clean: bool,
    /// The log position the checkpoint holds every change before.
    pub(super) through: Lsn,
    /// Where recovery reads the log from. It is the first record of the
    /// oldest transaction open at the checkpoint, or `through`.
    pub(super) start: Lsn,
    /// The highest transaction id or timestamp it had given.
    pub(super) highest: u64,
    /// The wall time of its last commit, in microseconds from 1970.
    pub(super) wall: i64,
    /// Its covered timestamp, and the abort records past it.
    pub(super) covered: Covered,
    /// The highest commit timestamp a version it holds may carry (RULES.md
    /// D1607).
    pub(super) stamped: u64,
    /// Its definitions, as they were (`db/snapshot.rs`).
    pub(super) snapshot: Snapshot,
    /// Each table's locator.
    pub(super) tables: Vec<(QualifiedName, u32, Vec<u8>)>,
    /// Each index's locator.
    pub(super) indexes: Vec<(String, u32, Vec<u8>)>,
}

impl Image {
    /// It in bytes, its tables and indexes in order of name, so an image of
    /// the same database is the same bytes (RULES.md D1164).
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if it lists more tables or indexes, or its snapshot
    /// more of anything, than a stored count holds (`sized`).
    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        self.sized()?;
        let mut out = vec![IMAGE_FORMAT];
        out.put_u8(u8::from(self.clean));
        out.put_u64(self.through.0);
        out.put_u64(self.start.0);
        out.put_u64(self.highest);
        out.put_u64(self.wall.cast_unsigned());
        out.put_u64(self.covered.through());
        out.put_u64(self.stamped);
        let abandoned = self.covered.abandoned();
        out.put_u32(count_of(abandoned.len()));
        for at in abandoned {
            out.put_u64(at);
        }
        self.snapshot.put(&mut out);
        out.put_u32(count_of(self.tables.len()));
        let mut tables: Vec<_> = self.tables.iter().collect();
        tables.sort_by(|a, b| (&a.0.auth, &a.0.ident).cmp(&(&b.0.auth, &b.0.ident)));
        for (name, generation, locator) in tables {
            out.put_str(&name.auth);
            out.put_str(&name.ident);
            out.put_u32(*generation);
            out.put_bytes(locator);
        }
        out.put_u32(count_of(self.indexes.len()));
        let mut indexes: Vec<_> = self.indexes.iter().collect();
        indexes.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, generation, locator) in indexes {
            out.put_str(name);
            out.put_u32(*generation);
            out.put_bytes(locator);
        }
        crate::db::put_sign_ins(&mut out, &self.snapshot.sign_ins);
        Ok(out)
    }

    /// Checks its sizes once before it is encoded, so its encoder cuts no
    /// count (RULES.md D30): its lists of tables and indexes, and its
    /// snapshot's (`Snapshot::sized`).
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if a list is past what a stored count holds.
    fn sized(&self) -> Result<()> {
        fits(self.tables.len(), "an image's list of tables")?;
        fits(self.indexes.len(), "an image's list of indexes")?;
        fits(self.covered.abandoned().len(), "an image's list of abort records")?;
        self.snapshot.sized()
    }

    /// Whether `last`, the image recorded last, is this one but for the
    /// highest id given, the covered timestamp and the highest commit
    /// timestamp a version may carry, each no higher than its own (RULES.md
    /// D1164, D1503, D1607). Recording it again would change nothing. An
    /// image of the same log position follows no record logged, so nothing
    /// kept holds an id given since, nor a version of a commit since.
    pub(super) fn recorded_in(&self, last: &[u8]) -> bool {
        let Ok(mut mine) = self.encode() else { return false };
        let as_last = |bytes: &mut Vec<u8>, at: std::ops::Range<usize>, own: u64| {
            let word = last.get(at.clone()).and_then(|b| <[u8; 8]>::try_from(b).ok());
            let Some(was) = word.map(u64::from_le_bytes) else { return false };
            bytes.get_mut(at).is_some_and(|to| {
                to.copy_from_slice(&was.to_le_bytes());
                was <= own
            })
        };
        let highest = as_last(&mut mine, HIGHEST, self.highest);
        let covered = as_last(&mut mine, COVERED, self.covered.through());
        let stamped = as_last(&mut mine, STAMPED, self.stamped);
        highest && covered && stamped && mine == last
    }

    /// The log position `last`, the image recorded last, holds every change
    /// before, if it is of a clean close.
    pub(super) fn clean_through(last: &[u8]) -> Option<Lsn> {
        let through = last.get(THROUGH).and_then(|b| <[u8; 8]>::try_from(b).ok()).map(u64::from_le_bytes)?;
        (last.first() == Some(&IMAGE_FORMAT) && last.get(1) == Some(&1)).then_some(Lsn(through))
    }

    /// The image `bytes` give.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if they are not one of this format, whole.
    pub(super) fn decode(bytes: &[u8], types: &TypeRegistry) -> Result<Image> {
        let mut r = Reader::new(bytes, "catalog image").with_types(types);
        if r.u8()? != IMAGE_FORMAT {
            return Err(r.corrupt("its format is not known"));
        }
        let clean = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(r.corrupt("its clean flag is neither 0 nor 1")),
        };
        let (through, start, highest, wall) = (Lsn(r.u64()?), Lsn(r.u64()?), r.u64()?, r.u64()?.cast_signed());
        let (covered, stamped) = (r.u64()?, r.u64()?);
        let abandoned = (0..r.u32()?).map(|_| r.u64()).collect::<Result<Vec<_>>>()?;
        let covered = Covered::of(covered, &abandoned);
        let mut snapshot = Snapshot::get(&mut r)?;
        let tables = (0..r.u32()?)
            .map(|_| Ok((QualifiedName { auth: r.str()?, ident: r.str()? }, r.u32()?, r.bytes()?.to_vec())))
            .collect::<Result<_>>()?;
        let indexes = (0..r.u32()?).map(|_| Ok((r.str()?, r.u32()?, r.bytes()?.to_vec()))).collect::<Result<_>>()?;
        snapshot.sign_ins = crate::db::sign_ins(&mut r)?;
        r.finish()?;
        Ok(Image { clean, through, start, highest, wall, covered, stamped, snapshot, tables, indexes })
    }
}

// Unit tests. An image reads back as written, and malformed ones are
// refused (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;

    fn image(clean: bool) -> Image {
        Image {
            clean,
            through: Lsn(77),
            start: Lsn(40),
            highest: 9,
            wall: -3,
            covered: Covered::of(7, &[9, 11]),
            stamped: 8,
            snapshot: Snapshot::default(),
            tables: vec![(QualifiedName { auth: "A".into(), ident: "T".into() }, 2, vec![1, 2, 3])],
            indexes: vec![("I".into(), 2, vec![4]), ("J".into(), 0, Vec::new())],
        }
    }

    /// Verifies: [DESIGN] RULES.md D25, D1503, D1607, an image. Its flag,
    /// positions, highest id, last commit's wall time, covered timestamp
    /// and the abort records past it, the highest commit timestamp a
    /// version may carry, definitions and locators read back as written.
    #[test]
    fn an_image_reads_back_as_written() {
        let read = Image::decode(&image(true).encode().unwrap(), &TypeRegistry::default()).unwrap();
        assert_eq!((read.clean, read.through, read.start, read.highest, read.wall), (true, Lsn(77), Lsn(40), 9, -3));
        assert_eq!((read.covered, read.stamped), (Covered::of(7, &[9, 11]), 8));
        assert_eq!(format!("{:?}", read.snapshot), format!("{:?}", image(true).snapshot));
        assert_eq!((read.tables, read.indexes), (image(true).tables, image(true).indexes));
    }

    /// Verifies: [EXTENSION] RULES.md D2730, D2731. How each user signs in
    /// is kept at an image's end and read back. An image that ends before
    /// it, as one written before there were any, reads whole with none
    /// kept, so its users sign in as their verifiers say.
    #[test]
    fn an_image_keeps_how_users_sign_in_at_its_end() {
        let mut kept = image(true);
        kept.snapshot.sign_ins = vec![("ANN".into(), crate::db::SignIn::Certificate)];
        let bytes = kept.encode().unwrap();
        let read = Image::decode(&bytes, &TypeRegistry::default()).unwrap();
        assert_eq!(read.snapshot.sign_ins, kept.snapshot.sign_ins);
        let none = image(true).encode().unwrap();
        let older = &none[..none.len() - 4];
        let read = Image::decode(older, &TypeRegistry::default()).unwrap();
        assert!(read.snapshot.sign_ins.is_empty() && read.indexes == image(true).indexes, "an older image reads whole");
    }

    /// Verifies: [DESIGN] RULES.md D25, D30. A regression test. A count
    /// past `u32::MAX` is refused with SQLCODE -900, a limit, before an
    /// image is encoded. It was cut to `u32::MAX` before, so an image or an
    /// export could be written with a count short of its entries, and then
    /// refused with -910, as if the API were misused.
    #[test]
    fn a_count_past_32_bits_is_refused() {
        let past = usize::try_from(u64::from(u32::MAX).checked_add(1).unwrap()).unwrap();
        assert_eq!(fits(past, "a list").err().map(|e| e.code), Some(Code::Unsupported));
        assert_eq!(fits(usize::try_from(u32::MAX).unwrap(), "a list").map_err(|e| e.code), Ok(()));
        assert_eq!(count_of(3), 3);
    }

    /// Verifies: [DESIGN] RULES.md D25. An image of an unknown format, a
    /// clean flag neither 0 nor 1, bytes past its end, or cut short, is
    /// refused with SQLCODE -916.
    #[test]
    fn malformed_images_are_refused() {
        let whole = image(false).encode().unwrap();
        let mut flag = whole.clone();
        flag[1] = 2;
        let mut format = whole.clone();
        format[0] = 9;
        for bad in [format, flag, [whole.clone(), vec![0]].concat(), whole[..whole.len() - 1].to_vec()] {
            assert_eq!(Image::decode(&bad, &TypeRegistry::default()).err().map(|e| e.code), Some(Code::Corrupt));
        }
    }

    /// Verifies: [DESIGN] RULES.md D1164, D1503, D1607. An image is the
    /// one recorded last if it differs only by a higher id given, a higher
    /// covered timestamp or a higher commit timestamp a version may carry,
    /// as a start that changes nothing moves them. One whose covered or
    /// carried timestamp is lower, or whose abort records past it differ,
    /// is not. MC/DC pairs, each timestamp higher against lower, and the
    /// abort records the same against not.
    #[test]
    fn an_image_is_the_last_but_for_a_later_id_or_covered_timestamp() {
        let last = image(true).encode().unwrap();
        let later = Image { highest: 12, covered: Covered::of(8, &[9, 11]), stamped: 10, ..image(true) };
        assert!(later.recorded_in(&last));
        assert!(!Image { stamped: 7, ..image(true) }.recorded_in(&last), "a lower carried timestamp");
        assert!(!Image { covered: Covered::of(6, &[9, 11]), ..image(true) }.recorded_in(&last), "lower");
        assert!(!Image { covered: Covered::of(7, &[9]), ..image(true) }.recorded_in(&last), "other abort records");
    }
}
