//! Unit tests of log records. Every kind of record reads back as written,
//! and what is not a record is refused (RULES.md R-TEST-1, R-TEST-2).

use super::kinds::{COMMIT, USER};
use super::*;
use crate::bytes::{Put, Reader};
use crate::db::{RoleMade, UserLimits, UserMade};
use crate::error::Code;
use crate::value::datetime::Now;
use crate::value::types::TypeRegistry;
use crate::value::{DataType, Decimal, Value};

fn table() -> QualifiedName {
    QualifiedName { auth: "AUTH".into(), ident: "TÄBLE".into() }
}

/// Values at the edges of each kind.
fn edge_row() -> Row {
    vec![
        Value::Null,
        Value::Char(String::new().into()),
        Value::Char("héllo ✓".into()),
        Value::Exact(Decimal::new(i128::MIN, 0)),
        Value::Exact(Decimal::new(i128::MAX, 18)),
        Value::Approx(f64::NAN),
        Value::Approx(-0.0),
        Value::Approx(f64::INFINITY),
        Value::Approx(1.5),
    ]
}

/// A record of user ANN, of `verifier`, giving it `made`.
fn user(verifier: Option<Vec<u8>>, made: UserMade) -> Change {
    Change::User { name: "ANN".into(), verifier, made }
}

/// All a user's record may give a user created (RULES.md D2793).
fn everything() -> UserMade {
    UserMade {
        owns: true,
        limits: Some(UserLimits { connections: Some(0), statements: None, workers: Some(u32::MAX) }),
        sign_in: Some(crate::db::SignIn::Certificate),
        role: RoleMade::To("R".into()),
        cutoff: crate::db::CutoffChange::Set(-1),
    }
}

/// What a user's record gives a user changed with each of its limits and
/// its default role taken away (RULES.md D2796, D2797).
fn taken() -> UserMade {
    UserMade { limits: Some(UserLimits::default()), role: RoleMade::Taken, ..UserMade::default() }
}

/// One record of every kind.
fn every_kind() -> Vec<Record> {
    let changes = [
        Change::Insert { table: table(), generation: 0, row: 7, after: edge_row() },
        Change::InsertRows { table: table(), generation: 3, rows: vec![(7, edge_row()), (9, vec![]), (u64::MAX, edge_row())] },
        Change::Update { table: table(), generation: u32::MAX, row: u64::MAX, before: vec![], after: edge_row() },
        Change::Delete { table: table(), generation: 7, row: 0, before: edge_row() },
        Change::GroupLoaded(GroupLoaded { table: table(), generation: 4, first: 1, last: u64::MAX, extent: vec![0, 0xFF, 9] }),
        Change::Commit { at: 42, wall: 7, floor: u64::MAX, global: 0 },
        Change::Commit { at: 43, wall: 8, floor: 0, global: u64::MAX },
        Change::Prepared {
            name: vec![0, 0xFF, 7],
            time: u64::MAX,
            joined: vec![table(), table()],
            ranges: vec![2, u64::MAX],
            fellows: vec![],
        },
        Change::Prepared { name: vec![], time: 0, joined: vec![], ranges: vec![], fellows: vec![3, 1] },
        Change::Forgotten { name: vec![0, 0xFF, 7] },
        Change::Ranged(Ranged::Bounds(crate::span::Bounds::serving(u64::MAX, crate::span::Interval::every(), (0, u64::MAX)))),
        Change::Ranged(Ranged::Bounds(crate::span::Bounds {
            state: crate::span::bounds::State::Merging,
            peer: 7,
            handing: Some(crate::span::Interval { low: vec![0, 0xFF], high: Some(vec![1]) }),
            ..crate::span::Bounds::serving(2, crate::span::Interval { low: vec![], high: Some(vec![0xFF]) }, (1, 3))
        })),
        Change::Ranged(Ranged::Adopted(vec![0, 0xFF, 7])),
        Change::RestorePoint { name: "BEFORE".into(), wall: -3 },
        Change::RangeRestored { branch: u64::MAX, wall: -4 },
        Change::Abort { at: u64::MAX },
        Change::Abort { at: 0 },
        Change::Checkpoint,
        Change::StatementUndone { from: Lsn(u64::MAX) },
        Change::Stale { through: Lsn(9), index: "I".into(), row: u64::MAX, key: edge_row() },
        Change::LobPut { table: table(), generation: u32::MAX, id: u64::MAX, body: vec![0, 0xFF, 7] },
        Change::LobStale { through: Lsn(u64::MAX), table: table(), ids: vec![0, 9, u64::MAX] },
        Change::Setting { name: "LOCKS.WAIT".into(), value: Some(Value::Char("ON".into())) },
        Change::Setting { name: "OPTIMIZER.MAX_PASSES".into(), value: None },
        user(Some(vec![0, 255, 7]), UserMade::default()),
        user(Some(vec![0, 255, 7]), UserMade { owns: true, ..UserMade::default() }),
        user(Some(vec![]), everything()),
        user(Some(vec![]), taken()),
        user(None, UserMade::default()),
        user(Some(vec![9]), UserMade { cutoff: crate::db::CutoffChange::Taken, ..UserMade::default() }),
        user(Some(vec![1]), UserMade { cutoff: crate::db::CutoffChange::Taken, ..taken() }),
        user(Some(vec![]), UserMade { owns: true, cutoff: crate::db::CutoffChange::Set(7), ..UserMade::default() }),
        Change::Reconfiguration { members: "1=db1:7423,2=db2:7423".into() },
        Change::Sequence { name: table(), epoch: u64::MAX, resume: i128::MIN },
        Change::Sequence { name: table(), epoch: 1, resume: i128::MAX },
    ];
    let all = changes.into_iter().chain(users()).chain(indexes()).chain(drops()).chain(definitions()).chain(spatial());
    all.enumerate().map(|(n, change)| Record { tx: u64::try_from(n).unwrap().checked_add(1).unwrap(), change }).collect()
}

/// One record of each kind about a user but its creation: its owner,
/// its leave to create roles, limits, default role, way of signing in,
/// protection and log of statements, and an entry of that log.
fn users() -> Vec<Change> {
    vec![
        Change::Owner { name: "ANN".into() },
        Change::RoleCreator { name: "ANN".into(), allowed: true },
        Change::RoleCreator { name: String::new(), allowed: false },
        Change::UserLimits { name: "ANN".into(), limits: UserLimits { connections: Some(0), statements: None, workers: Some(u32::MAX) } },
        Change::UserLimits { name: "ANN".into(), limits: UserLimits::default() },
        Change::UserRole { name: "ANN".into(), role: Some("CLERK".into()) },
        Change::UserRole { name: "ANN".into(), role: None },
        Change::UserSignIn { name: "ANN".into(), sign_in: crate::db::SignIn::Certificate },
        Change::UserSignIn { name: "ANN".into(), sign_in: crate::db::SignIn::PasswordOrCertificate },
        Change::UserProtected { name: "ANN".into(), protected: true },
        Change::UserProtected { name: "ANN".into(), protected: false },
        Change::UserStatementLog { name: "ANN".into(), on: true },
        Change::UserStatementLog { name: "ANN".into(), on: false },
        Change::StatementLogged(std::sync::Arc::new(crate::db::LoggedStatement {
            user: "ANN".into(),
            text: "SELECT 'é' FROM T".into(),
            began: i64::MIN,
            ended: i64::MAX,
            state: crate::error::SqlState::DIVISION_BY_ZERO,
            rows: u64::MAX,
        })),
    ]
}

/// One record of each kind about an index: made, altered with no option
/// and with some, dropped, trained and its structure changed.
fn indexes() -> Vec<Change> {
    vec![
        Change::CreateIndex {
            name: "I".into(),
            table: table(),
            columns: vec!["K".into(), "L".into()],
            method: "btree".into(),
            options: vec![("FILL".into(), Value::Approx(0.5)), ("SHAPE".into(), Value::Char("TALL".into()))],
            expressions: vec![(0, "UPPER(\"N\")".into()), (3, "A + B".into())],
        },
        Change::AlterIndex { name: "I".into(), options: vec![] },
        Change::AlterIndex {
            name: "ïndex".into(),
            options: vec![("HNSW.EF_SEARCH".into(), Value::Exact(Decimal::new(64, 0))), ("SHAPE".into(), Value::Char("TALL".into()))],
        },
        Change::DropIndex { name: "I".into() },
        Change::Trained { index: "ïndex".into(), state: vec![0, 0xFF, 7] },
        Change::Trained { index: String::new(), state: vec![] },
        Change::Linked { index: "ïndex".into(), first: u64::MAX, deltas: vec![2, 0xFF, 7] },
        Change::Linked { index: String::new(), first: 0, deltas: vec![] },
    ]
}

/// One record of a DROP of each kind of object, CASCADE and RESTRICT.
fn drops() -> Vec<Change> {
    vec![
        Change::Drop { object: DropTarget::Table(table()), cascade: true },
        Change::Drop { object: DropTarget::View(table()), cascade: false },
        Change::Drop { object: DropTarget::Schema("AUTH".into()), cascade: true },
        Change::Drop { object: DropTarget::Domain(table()), cascade: false },
        Change::Drop { object: DropTarget::Assertion(table()), cascade: true },
        Change::Drop { object: DropTarget::Collation(table()), cascade: false },
        Change::Drop { object: DropTarget::Sequence(table()), cascade: true },
        Change::Drop { object: DropTarget::XmlSchema(table()), cascade: false },
        Change::Drop { object: DropTarget::XQueryModule(table()), cascade: true },
        Change::Drop { object: DropTarget::Type(table()), cascade: false },
        Change::Drop { object: DropTarget::Trigger(table()), cascade: true },
        Change::Drop { object: DropTarget::Routine(table()), cascade: false },
        Change::Drop { object: DropTarget::Module(table()), cascade: true },
        Change::Drop { object: DropTarget::Ordering(table()), cascade: false },
        Change::Drop { object: DropTarget::Model(table()), cascade: true },
        Change::Drop { object: DropTarget::Pipeline(table()), cascade: false },
        Change::Drop { object: DropTarget::Extension(table()), cascade: true },
        Change::Drop { object: DropTarget::Cast(Box::new((DataType::Boolean, DataType::Date))), cascade: false },
        Change::Drop { object: DropTarget::Transform(table(), Some("G".into())), cascade: true },
        Change::Drop { object: DropTarget::Transform(table(), None), cascade: false },
    ]
}

/// One record of each schema definition. These are a `<schema>`, and
/// statements of a transaction, with the epochs of sequence generators
/// they gave.
fn definitions() -> Vec<Change> {
    let graphs = [DropTarget::Graph(table()), DropTarget::GraphType(table()), DropTarget::GqlGraph(table())];
    let mut all: Vec<Change> =
        graphs.into_iter().zip([false, true, false]).map(|(object, cascade)| Change::Drop { object, cascade }).collect();
    all.extend([
        Change::AlterTable {
            table: table(),
            action: "ADD COLUMN \"K\" INTEGER NOT NULL".into(),
            schema: "S".into(),
            zone: -779,
            epochs: vec![],
            typed: true,
            tags: vec![],
        },
        Change::AlterTable {
            table: table(),
            action: "ALTER \"K\" RESTART".into(),
            schema: "S".into(),
            zone: 0,
            epochs: vec![3, u64::MAX],
            typed: false,
            tags: vec![(table(), 1_099_511_627_776), (table(), u64::MAX)],
        },
        Change::Schema {
            sql: "CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)".into(),
            owner: "A".into(),
            engines: vec![("T".into(), "rowstore".into())],
            now: Now { utc: i64::MIN, zone: -330 },
            epochs: vec![1, u64::MAX],
            typed: true,
            numbered: true,
            tags: vec![(table(), 2_199_023_255_553)],
        },
    ]);
    all.extend(defined());
    all
}

/// Two schema statements' records, of every field and of none.
fn defined() -> [Change; 2] {
    [
        Change::Defined {
            auth: "A".into(),
            role: Some("R\u{e9}".into()),
            schema: "B".into(),
            now: Now { utc: i64::MAX, zone: 780 },
            sql: "CREATE TABLE T (K INTEGER)".into(),
            placed: Some(("rowstore".into(), u32::MAX)),
            epochs: vec![7],
            typed: true,
            numbered: false,
            tags: vec![(table(), 3_298_534_883_328)],
        },
        Change::Defined {
            auth: String::new(),
            role: None,
            schema: String::new(),
            now: Now::default(),
            sql: "GRANT SELECT ON T TO B".into(),
            placed: None,
            epochs: vec![],
            typed: false,
            numbered: true,
            tags: vec![],
        },
    ]
}

/// One record of each change to the spatial catalog. These are a reference
/// system defined, and a geometry column no longer registered.
fn spatial() -> Vec<Change> {
    vec![
        Change::Spatial(crate::catalog::SpatialChange::Define(crate::catalog::SpatialRefSysDesc {
            name: "ßystem".into(),
            id: i32::MIN,
            organization: Some((String::new(), i32::MAX)),
            definition: "LOCAL_CS[\"x\"]".into(),
            description: None,
        })),
        Change::Spatial(crate::catalog::SpatialChange::Unregister(table(), String::new())),
    ]
}

/// Verifies: [DESIGN] RULES.md D25, log records. Every kind of record reads
/// back exactly as written, with values at the edges of every kind. These
/// are empty and non-ASCII strings, the extremes of exact numbers, NaN,
/// -0.0 and infinity. Its bytes, written again, are the same.
#[test]
fn every_kind_of_record_reads_back_as_written() {
    for record in every_kind() {
        let bytes = record.encode();
        let read = Record::decode(&bytes, &TypeRegistry::default()).unwrap();
        assert_eq!(read.encode(), bytes, "{record:?}");
        assert_eq!(read.tx, record.tx);
        assert_eq!(format!("{:?}", read.change), format!("{:?}", record.change));
    }
}

/// Verifies: [DESIGN] RULES.md D25, log records. The format is fixed. A
/// commit record is version, kind, transaction, commit timestamp, wall
/// time (RULES.md D164), floor (D1500) and global timestamp (D3777),
/// little-endian.
#[test]
fn the_format_is_fixed() {
    let bytes = Record { tx: 0x0102, change: Change::Commit { at: 0x0A0B, wall: 0, floor: 0x0A0A, global: 0x0C0C } }.encode();
    assert_eq!(
        bytes,
        [
            &[RECORD_VERSION, COMMIT][..],
            &0x0102_u64.to_le_bytes(),
            &0x0A0B_u64.to_le_bytes(),
            &0_i128.to_le_bytes(),
            &0x0A0A_u64.to_le_bytes(),
            &0x0C0C_u64.to_le_bytes()
        ]
        .concat()
    );
}

/// Verifies: [DESIGN] RULES.md D3412. A schema statement's record holds
/// its flags byte before its span tags, bit 0 typed statically and bit 1 its epochs numbering
/// its routines, each read back as written. An older record, whose byte is
/// 1 or 0, reads as typed as it says and numbering none.
#[test]
fn a_definitions_flags_byte_keeps_older_records() {
    let defined = |typed, numbered| Change::Defined {
        auth: "A".into(),
        role: None,
        schema: "A".into(),
        now: Now::default(),
        sql: "CREATE FUNCTION F () RETURNS INTEGER RETURN 1".into(),
        placed: None,
        epochs: vec![4],
        typed,
        numbered,
        tags: vec![],
    };
    // The flags byte comes before the span tags' count u32, 0.
    let flags = |bytes: &[u8]| bytes.len() - 5;
    for (typed, numbered, byte) in [(false, false, 0_u8), (true, false, 1), (false, true, 2), (true, true, 3)] {
        let bytes = Record { tx: 1, change: defined(typed, numbered) }.encode();
        assert_eq!(bytes.get(flags(&bytes)), Some(&byte), "typed {typed}, numbered {numbered}");
        let read = Record::decode(&bytes, &TypeRegistry::default()).unwrap();
        assert_eq!(format!("{:?}", read.change), format!("{:?}", defined(typed, numbered)), "read back");
    }
    let mut older = Record { tx: 1, change: defined(true, true) }.encode();
    let at = flags(&older);
    older[at] = 1;
    let read = Record::decode(&older, &TypeRegistry::default()).unwrap();
    assert_eq!(format!("{:?}", read.change), format!("{:?}", defined(true, false)));
}

/// Verifies: [DESIGN] RULES.md D25, log records. Bytes that are not a whole
/// record are refused with SQLCODE -916, never misread. They are a record
/// cut at any byte, one with a byte after its end, and an unknown version,
/// kind of record, value or object dropped. They are also a string that is
/// not UTF-8, a time zone displacement out of range, and a count of values
/// far beyond what follows, refused without allocating for it.
#[test]
fn what_is_not_a_record_is_refused() {
    let corrupt = |bytes: &[u8]| Record::decode(bytes, &TypeRegistry::default()).err().map(|e| e.code);
    for record in every_kind() {
        let bytes = record.encode();
        for cut in 0..bytes.len() {
            assert_eq!(corrupt(&bytes[..cut]), Some(Code::Corrupt), "{record:?} cut at {cut}");
        }
        assert_eq!(corrupt(&[&bytes[..], &[0]].concat()), Some(Code::Corrupt), "a byte after the end");
    }
    let abort = Record { tx: 1, change: Change::Abort { at: 0 } }.encode();
    let mut version = abort.clone();
    version[0] = 9;
    assert!(Record::decode(&version, &TypeRegistry::default()).unwrap_err().msg.contains("version 9"));
    let mut kind = abort.clone();
    kind[1] = 99;
    assert_eq!(corrupt(&kind), Some(Code::Corrupt));
    let mut object = Record { tx: 1, change: Change::Drop { object: DropTarget::Schema("S".into()), cascade: false } }.encode();
    object[10] = 9;
    assert_eq!(corrupt(&object), Some(Code::Corrupt), "an unknown kind of object dropped");
    let mut insert = Record { tx: 1, change: Change::Insert { table: table(), generation: 0, row: 1, after: vec![Value::Null] } }.encode();
    let tag = insert.len() - 1;
    insert[tag] = 77;
    assert_eq!(corrupt(&insert), Some(Code::Corrupt), "an unknown kind of value");
    let (sql, owner, now) = ("ab".into(), String::new(), Now::default());
    let change = Change::Schema { sql, owner, engines: vec![], now, epochs: vec![], typed: false, numbered: false, tags: vec![] };
    let schema = Record { tx: 1, change }.encode();
    let refused = |bytes: &[u8]| Record::decode(bytes, &TypeRegistry::default()).unwrap_err();
    // After "ab" come its engines' count u32, its displacement and instant,
    // each an i128, its epochs' count u32, its flags, a u8, and its span
    // tags' count u32.
    let tail = 4 + 16 + 16 + 4 + 1 + 4;
    let mut not_utf8 = schema.clone();
    let last = not_utf8.len() - tail - 1;
    not_utf8[last] = 0xFF;
    let bad_text = refused(&not_utf8);
    assert!(bad_text.code == Code::Corrupt && bad_text.msg.contains("not UTF-8"), "{}", bad_text.msg);
    let mut far = schema.clone();
    let zone = far.len() - tail + 4;
    far[zone..zone + 16].copy_from_slice(&i128::MAX.to_le_bytes());
    let bad_zone = refused(&far);
    assert!(bad_zone.code == Code::Corrupt && bad_zone.msg.contains("time zone displacement is out of range"), "{}", bad_zone.msg);
    let mut huge = Record { tx: 1, change: Change::Delete { table: table(), generation: 0, row: 1, before: vec![] } }.encode();
    let count = huge.len() - 4;
    huge[count..].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(corrupt(&huge), Some(Code::Corrupt));
}

/// Verifies: [DESIGN] RULES.md D57, `KINDS`. It lists every kind of record
/// and only those. Each tag `Record::decode` reads as a kind is listed,
/// once, in tag order. Those are all but the tags it refuses as of no kind.
/// The records of every kind, each of a kind `Change::kind` gives, cover
/// the list. So each is read back as written.
#[test]
fn kinds_are_listed() {
    let known = |tag: u8| match Record::decode(&[&[RECORD_VERSION, tag][..], &1_u64.to_le_bytes()].concat(), &TypeRegistry::default()) {
        Ok(_) => true,
        Err(e) => !e.msg.contains("no kind of record has tag"),
    };
    let read: Vec<u8> = (0_u8..=u8::MAX).filter(|&tag| known(tag)).collect();
    assert_eq!(read, KINDS.to_vec(), "the tags decode reads, in order, are KINDS");
    let mut written: Vec<u8> = every_kind().iter().map(|r| r.change.kind()).collect();
    written.sort_unstable();
    written.dedup();
    assert_eq!(written, KINDS.to_vec(), "every kind is read back as written");
}

/// Verifies: [DESIGN] RULES.md D25, R-ERR-1. A definition's
/// CURRENT_TIMESTAMP whose instant is out of range is SQLCODE -916, never
/// misread.
#[test]
fn an_instant_out_of_range_is_corrupt() {
    let mut written = Vec::new();
    written.put_i128(0);
    written.put_i128(i128::MAX);
    assert_eq!(now(&mut Reader::new(&written, "record")).err().map(|e| e.code), Some(Code::Corrupt));
}

/// Verifies: [EXTENSION] RULES.md D530. The record of rows inserted
/// together, made from the rows as they are held, is the one
/// `Record::encode` writes of them, and is read back as those rows.
#[test]
fn rows_inserted_together_are_one_record() {
    let rows = vec![edge_row(), vec![], edge_row()];
    let ids = [3, 4, u64::MAX];
    let made = insert_rows_record(5, (&table(), 2), &ids, &rows);
    let change = Change::InsertRows { table: table(), generation: 2, rows: ids.iter().copied().zip(rows.clone()).collect() };
    assert_eq!(made, Record { tx: 5, change }.encode());
    let read = Record::decode(&made, &TypeRegistry::default()).unwrap();
    let Change::InsertRows { rows: back, generation, .. } = read.change else { panic!("{:?}", read.change) };
    assert_eq!((generation, back.len(), read.tx), (2, 3, 5));
}

/// Verifies: [DESIGN] RULES.md D750. The records of an update and a delete
/// made from the rows as they are held are the bytes `Record::encode`
/// writes of their changes, and read back as written.
#[test]
fn records_made_from_held_rows_are_their_changes() {
    let (before, mut after) = (edge_row(), edge_row());
    after[2] = Value::Char("changed".into());
    let update = Change::Update { table: table(), generation: 3, row: 9, before: before.clone(), after: after.clone() };
    let made = update_record(4, (&table(), 3), 9, (&before, &after));
    assert_eq!(made, Record { tx: 4, change: update }.encode());
    assert_eq!(Record::decode(&made, &TypeRegistry::default()).unwrap().encode(), made, "read back as written");
    let delete = Change::Delete { table: table(), generation: 3, row: 9, before: before.clone() };
    assert_eq!(delete_record(4, (&table(), 3), 9, &before), Record { tx: 4, change: delete }.encode());
}

/// The record of a user `ANN` of the flags `flags` and the bytes `rest`
/// after them, as one written by `put_user`.
fn user_record(flags: u8, rest: &[u8]) -> Vec<u8> {
    let mut bytes = vec![RECORD_VERSION, USER];
    bytes.extend_from_slice(&7_u64.to_le_bytes());
    bytes.put_str("ANN");
    bytes.push(flags);
    bytes.extend_from_slice(rest);
    bytes
}

/// Verifies: [EXTENSION] RULES.md D2791, D3022. A user's record of an
/// earlier build, its verifier byte 1 or 0, reads as it was written,
/// owning nothing and keeping the user's cutoff as it is. A record that
/// keeps a verifier, owns the database, and sets or takes away a cutoff
/// reads so, each flag apart from the others. An owner or a cutoff
/// changed by a record of no verifier, and a record that both sets and
/// takes away a cutoff, are refused as corrupt (SQLCODE -916). MC/DC pairs
/// of the flags' refusal: a flag on a record of no verifier against one of
/// a verifier (64 against 1 | 64, 2 against 1 | 2). A flag no record sets
/// is the test of `db::users::made`, as the bits below 6 are its own.
#[test]
fn a_users_record_says_in_its_flags_what_it_does_to_the_cutoff() {
    use crate::db::CutoffChange;
    let decoded = |bytes: &[u8]| Record::decode(bytes, &TypeRegistry::default()).map(|r| r.change).map_err(|e| e.code);
    let mut verifier = Vec::new();
    verifier.put_bytes(b"v");
    let read = |flags: u8, rest: &[u8]| match decoded(&user_record(flags, rest)) {
        Ok(Change::User { verifier: kept, made, .. }) => Ok((kept, made.owns, made.cutoff)),
        other => Err(other.err()),
    };
    let v = || Some(b"v".to_vec());
    assert_eq!(read(1, &verifier), Ok((v(), false, CutoffChange::Kept)), "an earlier build's");
    assert_eq!(read(0, &[]), Ok((None, false, CutoffChange::Kept)), "an earlier build's drop");
    assert_eq!(read(1 | 2, &verifier), Ok((v(), true, CutoffChange::Kept)), "an owner's");
    let set = [verifier.clone(), 5_u64.to_le_bytes().to_vec()].concat();
    assert_eq!(read(1 | 64, &set), Ok((v(), false, CutoffChange::Set(5))));
    assert_eq!(read(1 | 2 | 64, &set), Ok((v(), true, CutoffChange::Set(5))), "an owner's cutoff");
    assert_eq!(read(1 | 128, &verifier), Ok((v(), false, CutoffChange::Taken)));
    assert_eq!(read(1 | 2 | 128, &verifier), Ok((v(), true, CutoffChange::Taken)), "an owner's cutoff taken");
    for (flags, rest) in [(2, &verifier), (64, &set), (128, &verifier), (1 | 64 | 128, &set)] {
        assert_eq!(read(flags, rest), Err(Some(Code::Corrupt)), "flags {flags}");
    }
}
