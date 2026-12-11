//! \[DESIGN\] An image of a database as of a checkpoint (RULES.md D25),
//! which its catalog store records (`db/stores.rs`).
//!
//! It holds its definitions as they are, not every one made
//! (`db/snapshot.rs`), so it is as large as they are, whatever made them.
//! It holds each table's and index's locator, and the log position the
//! checkpoint holds every change before (`through`). It holds the
//! position of the first record of the oldest transaction open then
//! (`start`), from which recovery reads the log. Both are named for each
//! log stream, the database's own first (`log/streams.rs`, RULES.md D1643).
//! It holds the highest transaction id given and the highest commit
//! timestamp given, apart (RULES.md D1644), and the wall time of the last
//! commit (RULES.md D164). It holds the covered timestamp, below which every
//! commit it holds is read, with the timestamps past it that the abort
//! records it holds name (`txn/followed/covered.rs`, RULES.md D1503). A
//! primary's is its stable timestamp, which every commit then had reached,
//! and none past it. It holds the highest commit timestamp a version it
//! holds may carry, which a following database's own transaction ids do
//! not raise, so its store of older row versions begins its next life past
//! it (RULES.md D1546, D1607).
//!
//! It declares the features a reader must know (`disk/features.rs`,
//! RULES.md D1640), and names the database by the id it was given as it was
//! made, which its log's segments name too (RULES.md D1641).
//!
//! `clean` says the database was closed there, so nothing has changed
//! since. If the log ends there, it is reopened with nothing replayed
//! (`db/files.rs`). A database opened records its image again, not clean,
//! before anything else runs.
//!
//! ```text
//! image:  format u8 (IMAGE_FORMAT), requires u64, optional u64,
//!         clean u8 (0 or 1), database 16 bytes, highest id u64,
//!         highest timestamp u64, wall i64, covered u64, stamped u64,
//!         streams u32, each stream u64, through u64, start u64,
//!         above u32, each u64, snapshot (`db/snapshot.rs`),
//!         tables u32, each auth (str), ident (str), generation u32,
//!           locator (bytes),
//!         indexes u32, each name (str), its table's generation u32,
//!           locator (bytes),
//!         sign-ins u32, each user (str), way u8,
//!         default roles u32, each user (str), role (str),
//!         future privileges (`catalog/future.rs`),
//!         cutoffs u32, each user (str), cutoff i64,
//!         protected users u32, each user (str),
//!         statement logs u32, each user (str), statement log entries
//!           u32, each position u64, entry (`db/users/statement_log.rs`),
//!         wide future privileges (`catalog/future.rs`),
//!         remarks (`catalog/comments.rs`)
//! ```
//!
//! \[EXTENSION\] How each user whose way is kept signs in comes after the
//! indexes, so an image written before there were any ends before it and
//! reads whole, each of its users signing in as its verifier says
//! (`db/users/sign_in.rs`, RULES.md D2731). Each user's default role comes
//! next, so an image written before there were any ends before them and
//! reads whole, its users with none (`db/users/default_role.rs`, RULES.md
//! D2602). \[EXTENSION\] The privileges on schemas' future objects come
//! after them (RULES.md D3037), each user's certificate cutoff after
//! those (`db/users/cutoff.rs`, RULES.md D3022), the users the owner
//! protects after those (`db/users/protected.rs`, RULES.md D3063), then
//! the users whose log of statements is on and the log's entries, from
//! whose `through` on a record of the log is replayed into it (RULES.md
//! D2985), then the privileges on the future objects of every schema
//! or of the schemas one identifier owns (RULES.md D3257), and last the
//! remarks COMMENT ON set (RULES.md D3582). Each section that may be missing reads as none when
//! the image ends before it, so an image of each earlier shape, written
//! before any of them or before those after any one, reads whole.
//!
//! Fields are written through `bytes.rs`: integers little-endian, strings
//! and bytes after their length.

use std::ops::Range;

use super::snapshot::Snapshot;
use crate::bytes::{Put, Reader, count_of, fits};
use crate::catalog::QualifiedName;
use crate::disk::block::DATABASE_ID_BYTES;
use crate::disk::features::{FEATURES_BYTES, Features, IMAGE_KNOWS};
use crate::error::Result;
use crate::log::{Lsn, StreamPositions, get_streams, put_streams};
use crate::txn::{Covered, Timestamp, TxId};
use crate::value::types::TypeRegistry;

/// The format of an image.
pub const IMAGE_FORMAT: u8 = 1;
/// Where an image's clean flag lies in its bytes, after its format and
/// features.
const CLEAN: usize = 1 + FEATURES_BYTES;
/// The bytes of a u64 field, and of a count.
const WORD: usize = 8;
const COUNT: usize = 4;
/// The fields after it, each a u64 but the database's id, in order.
const HIGHEST_ID: Range<usize> = word(CLEAN + 1 + DATABASE_ID_BYTES);
const HIGHEST_TIMESTAMP: Range<usize> = word(HIGHEST_ID.end);
const WALL: Range<usize> = word(HIGHEST_TIMESTAMP.end);
const COVERED: Range<usize> = word(WALL.end);
const STAMPED: Range<usize> = word(COVERED.end);
/// Where the database's own log stream's `through` lies, after the count
/// of streams and its stream number.
const THROUGH: Range<usize> = word(STAMPED.end + COUNT + WORD);

/// The bytes of a u64 field at `at`.
const fn word(at: usize) -> Range<usize> {
    at..at.saturating_add(WORD)
}

/// \[DESIGN\] A database as of a checkpoint.
#[derive(Debug, Clone, Default)]
pub(super) struct Image {
    /// The features it declares, each required one known.
    pub(super) features: Features,
    /// Whether it was closed there.
    pub(super) clean: bool,
    /// The database's id, given as it was made (RULES.md D1641).
    pub(super) database: [u8; DATABASE_ID_BYTES],
    /// The log position the checkpoint holds every change of the
    /// database's own log stream before.
    pub(super) through: Lsn,
    /// Where recovery reads that log from. It is the first record of the
    /// oldest transaction open at the checkpoint, or `through`.
    pub(super) start: Lsn,
    /// The other log streams, as found (RULES.md D1643).
    pub(super) streams: Vec<StreamPositions>,
    /// The highest transaction id it had given.
    pub(super) highest_id: TxId,
    /// The highest commit timestamp it had given (RULES.md D1644).
    pub(super) highest_timestamp: Timestamp,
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
    /// \[EXTENSION\] The greatest global timestamp a commit had named
    /// (RULES.md D3777), 0 for an image that ends before it.
    pub(super) global: Timestamp,
    /// \[EXTENSION\] The decisions of transactions over ranges anchored
    /// here, kept for branches yet to learn them: each one's name, global
    /// timestamp and those branches' ranges (RULES.md D3777).
    pub(super) decided: Decisions,
    /// \[EXTENSION\] The bounds of the range it is of, none for a
    /// database that is no range's or was not told them (RULES.md D4190).
    pub(super) bounds: Option<crate::span::Bounds>,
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
        out.extend_from_slice(&self.features.to_bytes());
        out.put_u8(u8::from(self.clean));
        out.extend_from_slice(&self.database);
        out.put_u64(self.highest_id);
        out.put_u64(self.highest_timestamp);
        out.put_u64(self.wall.cast_unsigned());
        out.put_u64(self.covered.through());
        out.put_u64(self.stamped);
        put_streams(&mut out, (self.through, self.start), &self.streams);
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
        self.snapshot.put_later(&mut out);
        out.put_u64(self.global);
        put_decisions(&mut out, &self.decided);
        // [EXTENSION] RULES.md D4190. Last, and only a range's.
        if let Some(bounds) = &self.bounds {
            bounds.put(&mut out);
        }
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
        fits(self.streams.len().saturating_add(1), "an image's list of log streams")?;
        fits(self.decided.len(), "an image's list of decisions kept")?;
        self.snapshot.sized()
    }

    /// \[DESIGN\] Whether it is the image that names a database's id before
    /// its log is made, so nothing was ever logged there (RULES.md D4318).
    /// The image recorded once the log is made holds it through a position
    /// past 0, as every image after does.
    pub(super) fn unfinished(&self) -> bool {
        self.through == Lsn(0) && self.tables.is_empty() && self.indexes.is_empty()
    }

    /// Whether `last`, the image recorded last, is this one but for the
    /// highest id and commit timestamp given, the covered timestamp and the
    /// highest commit timestamp a version may carry, each no higher than its
    /// own (RULES.md D1164, D1503, D1607, D1644). Recording it again would
    /// change nothing. An image of the same log position follows no record
    /// logged, so nothing kept holds an id given since, nor a version of a
    /// commit since.
    pub(super) fn recorded_in(&self, last: &[u8]) -> bool {
        let Ok(mut mine) = self.encode() else { return false };
        let as_last = |bytes: &mut Vec<u8>, at: Range<usize>, own: u64| {
            let word = last.get(at.clone()).and_then(|b| <[u8; 8]>::try_from(b).ok());
            let Some(was) = word.map(u64::from_le_bytes) else { return false };
            bytes.get_mut(at).is_some_and(|to| {
                to.copy_from_slice(&was.to_le_bytes());
                was <= own
            })
        };
        let ids = as_last(&mut mine, HIGHEST_ID, self.highest_id);
        let timestamps = as_last(&mut mine, HIGHEST_TIMESTAMP, self.highest_timestamp);
        let covered = as_last(&mut mine, COVERED, self.covered.through());
        let stamped = as_last(&mut mine, STAMPED, self.stamped);
        ids && timestamps && covered && stamped && mine == last
    }

    /// The log position `last`, the image recorded last, holds every change
    /// of the database's own log stream before, if it is of a clean close.
    pub(super) fn clean_through(last: &[u8]) -> Option<Lsn> {
        let through = last.get(THROUGH).and_then(|b| <[u8; WORD]>::try_from(b).ok()).map(u64::from_le_bytes)?;
        (last.first() == Some(&IMAGE_FORMAT) && last.get(CLEAN) == Some(&1)).then_some(Lsn(through))
    }

    /// The image `bytes` give.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if they are not one of this format, whole, or require
    /// a feature this release does not know.
    pub(super) fn decode(bytes: &[u8], types: &TypeRegistry) -> Result<Image> {
        let mut r = Reader::new(bytes, "catalog image").with_types(types);
        if r.u8()? != IMAGE_FORMAT {
            return Err(r.corrupt("its format is not known"));
        }
        let features = Features::from_bytes(r.take(FEATURES_BYTES)?).unwrap_or_default();
        features.check(IMAGE_KNOWS, "the catalog image")?;
        let clean = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(r.corrupt("its clean flag is neither 0 nor 1")),
        };
        let database = <[u8; DATABASE_ID_BYTES]>::try_from(r.take(DATABASE_ID_BYTES)?).unwrap_or_default();
        let (highest_id, highest_timestamp, wall) = (r.u64()?, r.u64()?, r.u64()?.cast_signed());
        let (covered, stamped) = (r.u64()?, r.u64()?);
        let ((through, start), streams) = get_streams(&mut r)?;
        let abandoned = (0..r.u32()?).map(|_| r.u64()).collect::<Result<Vec<_>>>()?;
        let covered = Covered::of(covered, &abandoned);
        let mut snapshot = Snapshot::get(&mut r)?;
        let tables = (0..r.u32()?)
            .map(|_| Ok((QualifiedName { auth: r.str()?, ident: r.str()? }, r.u32()?, r.bytes()?.to_vec())))
            .collect::<Result<_>>()?;
        let indexes = (0..r.u32()?).map(|_| Ok((r.str()?, r.u32()?, r.bytes()?.to_vec()))).collect::<Result<_>>()?;
        snapshot.get_later(&mut r)?;
        let (global, decided) = over_ranges(&mut r)?;
        let bounds = if r.at_end() { None } else { Some(crate::span::Bounds::get(&mut r)?) };
        r.finish()?;
        Ok(Image {
            features,
            clean,
            database,
            through,
            start,
            streams,
            highest_id,
            highest_timestamp,
            wall,
            covered,
            stamped,
            snapshot,
            tables,
            indexes,
            global,
            decided,
            bounds,
        })
    }
}

/// \[EXTENSION\] Decisions kept of transactions over ranges: each one's
/// name, global timestamp and the ranges not yet sure of it (RULES.md D3777).
pub(super) type Decisions = Vec<(Vec<u8>, Timestamp, Vec<u64>)>;

/// \[EXTENSION\] Writes the decisions kept `decided`.
fn put_decisions(out: &mut Vec<u8>, decided: &Decisions) {
    out.put_u32(count_of(decided.len()));
    for (name, global, ranges) in decided {
        out.put_bytes(name);
        out.put_u64(*global);
        out.put_u32(count_of(ranges.len()));
        for range in ranges {
            out.put_u64(*range);
        }
    }
}

/// \[EXTENSION\] The global timestamp and the decisions kept that end an
/// image, 0 and none of an image that ends before them.
fn over_ranges(r: &mut Reader<'_>) -> Result<(Timestamp, Decisions)> {
    let global = if r.at_end() { 0 } else { r.u64()? };
    let decided = if r.at_end() { Vec::new() } else { decisions(r)? };
    Ok((global, decided))
}

/// \[EXTENSION\] The decisions kept that `put_decisions` wrote.
fn decisions(r: &mut Reader<'_>) -> Result<Decisions> {
    (0..r.u32()?)
        .map(|_| {
            let (name, global) = (r.bytes()?.to_vec(), r.u64()?);
            Ok((name, global, (0..r.u32()?).map(|_| r.u64()).collect::<Result<_>>()?))
        })
        .collect()
}

// Unit tests. An image reads back as written, and malformed ones are
// refused (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;

    fn image(clean: bool) -> Image {
        Image {
            features: Features::NONE,
            clean,
            database: [7; DATABASE_ID_BYTES],
            through: Lsn(77),
            start: Lsn(40),
            streams: vec![StreamPositions { stream: 3, through: Lsn(90), start: Lsn(80) }],
            highest_id: 9,
            highest_timestamp: 6,
            wall: -3,
            covered: Covered::of(7, &[9, 11]),
            stamped: 8,
            snapshot: Snapshot::default(),
            tables: vec![(QualifiedName { auth: "A".into(), ident: "T".into() }, 2, vec![1, 2, 3])],
            indexes: vec![("I".into(), 2, vec![4]), ("J".into(), 0, Vec::new())],
            global: 13,
            decided: vec![(vec![0, 1, 9], 12, vec![2, 3]), (Vec::new(), 0, Vec::new())],
            bounds: (!clean).then(|| crate::span::Bounds::serving(2, crate::span::Interval::every(), (1, 3))),
        }
    }

    /// Verifies: [DESIGN] RULES.md D25, D1503, D1607, D1641, D1643, D1644,
    /// an image. Its features, flag, database, positions of each log
    /// stream, highest id and highest commit timestamp apart, last
    /// commit's wall time, covered timestamp and the abort records past
    /// it, the highest commit timestamp a version may carry, definitions,
    /// locators, the greatest global timestamp, the decisions kept
    /// (D3777) and a range's bounds, or none (D4190), read back as
    /// written.
    #[test]
    fn an_image_reads_back_as_written() {
        let written = Image { features: Features { requires: 0, optional: 1 << 4 }, ..image(true) };
        let read = Image::decode(&written.encode().unwrap(), &TypeRegistry::default()).unwrap();
        assert_eq!((read.features, read.clean, read.database), (written.features, true, [7; DATABASE_ID_BYTES]));
        assert_eq!((read.through, read.start, read.streams), (Lsn(77), Lsn(40), image(true).streams));
        assert_eq!((read.highest_id, read.highest_timestamp, read.wall), (9, 6, -3));
        assert_eq!((read.covered, read.stamped), (Covered::of(7, &[9, 11]), 8));
        assert_eq!(format!("{:?}", read.snapshot), format!("{:?}", image(true).snapshot));
        assert_eq!((read.tables, read.indexes), (image(true).tables, image(true).indexes));
        assert_eq!((read.global, read.decided), (13, image(true).decided));
        assert_eq!(Image::clean_through(&written.encode().unwrap()), Some(Lsn(77)));
        assert_eq!(Image::clean_through(&image(false).encode().unwrap()), None);
        assert_eq!(read.bounds, None);
        let bounded = Image::decode(&image(false).encode().unwrap(), &TypeRegistry::default()).unwrap();
        assert_eq!(bounded.bounds, image(false).bounds);
    }

    /// The sections at an image's end, sign-ins, default roles, future
    /// privileges of one schema, certificate cutoffs, protected users, logs
    /// of statements, future privileges of many schemas and remarks, each
    /// kept with one of its kind.
    fn tail() -> Image {
        let mut kept = image(true);
        let s = &mut kept.snapshot;
        s.sign_ins = vec![("ANN".into(), crate::db::SignIn::Certificate)];
        s.default_roles = vec![("ANN".into(), "CLERK".into())];
        let (kind, action) = (crate::ast::SchemaObjects::Views, crate::catalog::FutureAction::Trigger);
        let scope = crate::ast::SchemaScope::Schema("ANN".into());
        let grant = crate::catalog::FutureGrant { grantor: "ANN".into(), grantee: None, scope, kind, action, grantable: true };
        let wide = crate::catalog::FutureGrant { scope: crate::ast::SchemaScope::OwnedBy("BOB".into()), ..grant.clone() };
        s.future = vec![grant, wide];
        s.cutoffs = vec![("ANN".into(), -5), ("BOB".into(), i64::MAX)];
        s.protected = vec!["ANN".into(), "BOB".into()];
        let entry = crate::db::LoggedStatement {
            user: "BOB".into(),
            text: "COMMIT".into(),
            began: 1,
            ended: 2,
            state: crate::error::SqlState::SUCCESSFUL_COMPLETION,
            rows: 0,
        };
        s.statement_logs = (vec!["BOB".into()], vec![(70, std::sync::Arc::new(entry))]);
        let on = crate::catalog::CommentKey::unqualified(crate::catalog::CommentKind::User, "ANN");
        s.comments.set(on, Some("the clerk"));
        kept
    }

    /// The bytes of each section at `kept`'s end, in the order written.
    fn tail_lengths(kept: &Image) -> [usize; 8] {
        let s = &kept.snapshot;
        let mut sections = [(); 8].map(|()| Vec::new());
        crate::db::users::put_sign_ins(&mut sections[0], &s.sign_ins);
        crate::db::users::put_default_roles(&mut sections[1], &s.default_roles);
        crate::catalog::future::put_future_grants(&mut sections[2], &s.future);
        crate::db::users::put_cutoffs(&mut sections[3], &s.cutoffs);
        crate::db::users::put_protected_users(&mut sections[4], &s.protected);
        crate::db::users::put_kept(&mut sections[5], &s.statement_logs.0, &s.statement_logs.1);
        crate::catalog::future::put_wide_future_grants(&mut sections[6], &s.future);
        crate::catalog::comments::put_comments(&mut sections[7], &s.comments);
        sections.map(|section| section.len())
    }

    /// Whether each section at the end of `s`'s image holds anything, in
    /// the order written.
    fn held(s: &Snapshot) -> [bool; 8] {
        let future = s.future.iter().any(|g| g.scope.schema().is_some());
        let wide = s.future.iter().any(|g| g.scope.schema().is_none());
        let (cutoffs, protected, logs) = (!s.cutoffs.is_empty(), !s.protected.is_empty(), !s.statement_logs.0.is_empty());
        [!s.sign_ins.is_empty(), !s.default_roles.is_empty(), future, cutoffs, protected, logs, wide, !s.comments.is_empty()]
    }

    /// Verifies: [EXTENSION] RULES.md D2602, D2730, D2731, D2981, D2985,
    /// D3022, D3037, D3063, D3257, D3582. How each user signs in, each
    /// user's default role, the privileges on one schema's future objects,
    /// each user's certificate cutoff, the users the owner protects, whose
    /// log of statements is on with the log's entries, the privileges on
    /// many schemas' future objects, and the remarks, are kept at an
    /// image's end in that order, followed by the greatest global timestamp
    /// and the decisions kept (D3777), and read back. An image that ends
    /// before the decisions keeps none, one that ends before that
    /// timestamp reads it as 0, and one that ends before any of the sections, as one
    /// of each earlier shape does, reads whole, with those it holds as
    /// written and none of the rest, so its users sign in as their
    /// verifiers say, have no default role, no future privileges, refuse no
    /// certificate by its time, have no protection and no log, and nothing
    /// has a remark.
    #[test]
    fn an_image_keeps_its_tail_and_reads_each_earlier_shape() {
        let kept = tail();
        let bytes = kept.encode().unwrap();
        let read = Image::decode(&bytes, &TypeRegistry::default()).unwrap();
        assert_eq!(format!("{:?}", read.snapshot), format!("{:?}", kept.snapshot));
        let decided: usize = 4 + kept.decided.iter().map(|(name, _, ranges)| 16 + name.len() + 8 * ranges.len()).sum::<usize>();
        let undecided = Image::decode(&bytes[..bytes.len() - decided], &TypeRegistry::default()).unwrap();
        assert_eq!((read.decided, undecided.global, undecided.decided.len()), (kept.decided.clone(), 13, 0));
        let mut cut = decided + 8;
        let before = Image::decode(&bytes[..bytes.len() - cut], &TypeRegistry::default()).unwrap();
        assert_eq!((read.global, before.global), (13, 0));
        assert_eq!(format!("{:?}", before.snapshot), format!("{:?}", kept.snapshot));
        for (missing, length) in tail_lengths(&kept).into_iter().enumerate().rev() {
            cut += length;
            let old = Image::decode(&bytes[..bytes.len() - cut], &TypeRegistry::default()).unwrap();
            let as_written = held(&old.snapshot).iter().enumerate().all(|(i, h)| *h == (i < missing));
            let entries = old.snapshot.statement_logs.1.is_empty() == (missing <= 5);
            assert!(entries && as_written, "cut before section {missing}");
            assert_eq!(old.indexes, kept.indexes);
        }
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

    /// Verifies: [DESIGN] RULES.md D25, D1643. An image of an unknown
    /// format, a clean flag neither 0 nor 1, bytes past its end, cut short,
    /// naming no log stream, or naming another first, is refused with
    /// SQLCODE -916.
    #[test]
    fn malformed_images_are_refused() {
        let whole = image(false).encode().unwrap();
        let mut flag = whole.clone();
        flag[CLEAN] = 2;
        let mut format = whole.clone();
        format[0] = 9;
        let streams = STAMPED.end;
        let mut none = whole.clone();
        none[streams..streams + COUNT].copy_from_slice(&0_u32.to_le_bytes());
        let mut other = whole.clone();
        other[streams + COUNT] = 5;
        for bad in [format, flag, [whole.clone(), vec![0]].concat(), whole[..whole.len() - 1].to_vec(), none, other] {
            assert_eq!(Image::decode(&bad, &TypeRegistry::default()).err().map(|e| e.code), Some(Code::Corrupt));
        }
    }

    /// Verifies: [DESIGN] RULES.md D1640. An image requiring a feature bit
    /// this release does not know is refused with SQLCODE -916, naming the
    /// image and the bit. One using a bit of its optional set reads.
    #[test]
    fn an_image_of_an_unknown_required_feature_is_refused() {
        let later = Image { features: Features { requires: 1 << 12, optional: 0 }, ..image(false) };
        let refused = Image::decode(&later.encode().unwrap(), &TypeRegistry::default()).unwrap_err();
        assert_eq!(refused.code, Code::Corrupt);
        assert!(refused.msg.contains("catalog image") && refused.msg.contains("bit 12"), "{}", refused.msg);
        let optional = Image { features: Features { requires: 0, optional: u64::MAX }, ..image(false) };
        assert!(Image::decode(&optional.encode().unwrap(), &TypeRegistry::default()).is_ok());
    }

    /// Verifies: [DESIGN] RULES.md D1164, D1503, D1607, D1644. An image is
    /// the one recorded last if it differs only by a higher id or commit
    /// timestamp given, a higher covered timestamp or a higher commit
    /// timestamp a version may carry, as a start that changes nothing moves
    /// them. One whose covered or carried timestamp, or highest commit
    /// timestamp, is lower, or whose abort records past it differ, is not.
    /// MC/DC pairs, each timestamp higher against lower, and the abort
    /// records the same against not.
    #[test]
    fn an_image_is_the_last_but_for_a_later_id_or_covered_timestamp() {
        let last = image(true).encode().unwrap();
        let later = Image { highest_id: 12, highest_timestamp: 7, covered: Covered::of(8, &[9, 11]), stamped: 10, ..image(true) };
        assert!(later.recorded_in(&last));
        assert!(!Image { stamped: 7, ..image(true) }.recorded_in(&last), "a lower carried timestamp");
        assert!(!Image { highest_timestamp: 5, ..image(true) }.recorded_in(&last), "a lower commit timestamp");
        assert!(!Image { covered: Covered::of(6, &[9, 11]), ..image(true) }.recorded_in(&last), "lower");
        assert!(!Image { covered: Covered::of(7, &[9]), ..image(true) }.recorded_in(&last), "other abort records");
    }
}
