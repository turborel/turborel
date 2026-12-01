//! \[DESIGN\] Log records (RULES.md D25). These are what the database writes
//! to its log, engine-neutral, as `TableStorage` speaks. They hold the row
//! changes of a transaction, with the row id and the before- and
//! after-images that redo and undo need. They hold its end, committed with
//! its commit timestamp (D29) or aborted. They hold changes of definitions,
//! settings and users, and what checkpoints log. The format is the
//! database's, the same on every platform, and versioned.
//!
//! ```text
//! record:  version u8 | kind u8 | transaction u64 | body
//! insert (1):  table | generation u32 | row id u64 | after-image row
//! update (2):  table | generation u32 | row id u64 | after-image row |
//!              the before-image's columns changed (`record/images.rs`)
//! delete (3):  table | generation u32 | row id u64 | before-image row
//! commit (4):  commit timestamp u64 | wall time i128 | floor u64
//! abort (5):   commit timestamp u64 it took and committed nothing at, 0
//!              for none
//! schema (6):  owner | the `<schema>` text | tables (count u32, each:
//!              identifier, engine) | now | epochs | typed u8
//! create index (7): name | table | columns (count u32, names) | method |
//!              options | expressions (count u32, each: place u32, text)
//! undone (8):  position u64 of the statement's first change
//! checkpoint (9): (nothing)
//! drop index (10): name
//! drop (11):   object u8, its kind's tag (`record/definitions.rs`: 1
//!              table, 2 view, 3 schema, to 22) | its name, or the
//!              schema's, a cast's two types, or a transform's type and
//!              group u8, 1 for one, then its name | cascade u8
//! alter table (12): table | the `<alter table action>` text | default
//!              schema | zone | epochs | typed u8
//! setting (13): name | value, null for its default again
//! alter index (14): name | options
//! stale (15):  checkpoint's position u64 | index | row id u64 | key row
//! user (16):   authorization identifier | kept u8 | verifier bytes, if kept
//! owner (17):  authorization identifier
//! defined (18): authorization identifier | role u8, 1 for one, then its
//!              name | default schema | the
//!              statement's text | placed u8, 1 for a table created, then
//!              its engine and its storage's generation u32 | now | epochs |
//!              typed u8
//! reconfiguration (19): members
//! sequence (20): sequence generator, as a table | epoch u64 | resume i128
//! role creator (21): authorization identifier | allowed u8
//! large object (22): table | generation u32 | object id u64 | body bytes
//! stale objects (23): checkpoint's position u64 | table | ids (count
//!              u32, each u64)
//! spatial (24): a change, as `catalog/codec/spatial.rs` says
//! restore point (25): name | wall time i128
//! insert rows (26): as `record/batch.rs` says
//! group loaded (27): as `record/groups.rs` says
//! user limits (28): authorization identifier | each of its CONNECTION,
//!              STATEMENT and WORKER LIMIT: set u8 | limit u32
//! trained (29): index | the state its method trained, bytes
//! table:   authorization identifier | identifier
//! options: count u32, each: name | value
//! zone:    time zone displacement in minutes, i128
//! now:     zone | instant, microseconds from 0001-01-01 00:00 UTC, i128
//! epochs:  count u32, each u64 (RULES.md D62)
//! ```
//!
//! A row change's generation is that of its table's storage
//! (`TableDesc::generation`). Integers are little-endian. Strings and bytes
//! are a length u32 and the bytes, UTF-8 for strings. Rows and values are as
//! in `value/codec.rs`. A record needs no checksum of its own, because the
//! block holding it has one.

use super::Lsn;
use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::error::{Code, Result, SqlError};
use crate::storage::{Row, RowId};
use crate::txn::{Timestamp, TxId};
use crate::value::Value;
use crate::value::codec::{put_row, put_value, row, value};
use crate::value::datetime::Now;
use crate::value::types::TypeRegistry;

/// The version of the format this code writes and reads.
pub const RECORD_VERSION: u8 = 1;

mod batch;
mod definitions;
mod groups;
mod images;
mod kinds;
mod lobs;
pub mod marks;
mod sized;

pub use batch::{
    delete_record, insert_record, insert_rows_record, put_delete_record, put_insert_record, put_update_record, put_update_record_image,
    put_update_record_of, update_record,
};
pub use definitions::DropTarget;
use definitions::{
    create_index, defined, dropped, options, put_altered, put_create_index, put_creator, put_defined, put_dropped, put_options, put_schema,
    put_sequence, put_user, schema, sequence, user,
};
pub use groups::{GroupLoaded, group_record_head};
pub use images::put_update_of;
use lobs::{lob_change, put_lob_change};

use kinds::{
    ABORT, ALTER_INDEX, ALTER_TABLE, CHECKPOINT, COMMIT, CREATE_INDEX, DEFINED, DELETE, DROP, DROP_INDEX, GROUP_LOADED, INSERT,
    INSERT_ROWS, LINKED, LOB_PUT, LOB_STALE, OWNER, RECONFIGURATION, RESTORE_POINT, ROLE_CREATOR, SCHEMA, SEQUENCE, SETTING, SPATIAL,
    STALE, STATEMENT_UNDONE, TRAINED, UPDATE, USER, USER_LIMITS,
};
pub use kinds::{KINDS, REPLICATED};

/// What a transaction did, as a log record.
#[derive(Debug, Clone)]
pub enum Change {
    /// A row inserted, as it was inserted.
    Insert {
        /// Its table.
        table: QualifiedName,
        /// The generation of the table's storage (`TableDesc::generation`).
        generation: u32,
        /// Its row id.
        row: RowId,
        /// The row inserted.
        after: Row,
    },
    /// \[EXTENSION\] Rows inserted together, each with its row id, as so
    /// many `Insert`s (RULES.md D530).
    InsertRows {
        /// Their table.
        table: QualifiedName,
        /// The generation of the table's storage (`TableDesc::generation`).
        generation: u32,
        /// Each row's id and the row inserted.
        rows: Vec<(RowId, Row)>,
    },
    /// \[EXTENSION\] A load's group, as its segment holds it (RULES.md D1146).
    GroupLoaded(GroupLoaded),
    /// A row updated, as it was and as it became.
    Update {
        /// Its table.
        table: QualifiedName,
        /// The generation of the table's storage (`TableDesc::generation`).
        generation: u32,
        /// Its row id.
        row: RowId,
        /// The row before.
        before: Row,
        /// The row after.
        after: Row,
    },
    /// A row deleted, as it was.
    Delete {
        /// Its table.
        table: QualifiedName,
        /// The generation of the table's storage (`TableDesc::generation`).
        generation: u32,
        /// Its row id.
        row: RowId,
        /// The row deleted.
        before: Row,
    },
    /// The transaction committed.
    Commit {
        /// Its commit timestamp (RULES.md D29).
        at: Timestamp,
        /// \[EXTENSION\] When it committed by the database's clock, for
        /// recovery to a time (RULES.md D164).
        wall: i64,
        /// The stable timestamp as its record was appended. Every commit
        /// before it had ended, so its record is earlier in the log, or it
        /// logged nothing (RULES.md D1500).
        floor: Timestamp,
    },
    /// \[EXTENSION\] A restore point, recovery's target by name (RULES.md
    /// D164); replayed as nothing.
    RestorePoint {
        /// Its name.
        name: String,
        /// When it was made by the database's clock.
        wall: i64,
    },
    /// The transaction was rolled back.
    Abort {
        /// The commit timestamp it took and committed nothing at, 0 for
        /// none (RULES.md D1501).
        at: Timestamp,
    },
    /// A statement of the transaction failed and was undone
    /// [X3.135-1986 §7.3 GR3b i]. Its changes logged at and after `from`
    /// are canceled.
    StatementUndone {
        /// The position of the statement's first change.
        from: Lsn,
    },
    /// \[DESIGN\] A checkpoint, logged and synced so that every record
    /// before it is durable before the pages holding what they record are
    /// (`db/checkpoint.rs`). One taken as the database is closed cleanly
    /// (`Database::close`) is logged before the engines capture what they
    /// hold, which then is every change logged before it; recovery skips it.
    Checkpoint,
    /// \[DESIGN\] An index entry of a version awaiting collection when the
    /// checkpoint holding every change before `through` was taken. Recovery
    /// from that checkpoint takes it back, because the crash lost the
    /// collection (`db/checkpoint.rs`).
    Stale {
        /// The position its checkpoint holds every change before.
        through: Lsn,
        /// The index.
        index: String,
        /// The row the entry is of.
        row: RowId,
        /// The entry's key.
        key: Row,
    },
    /// \[DESIGN\] An object of a table's large object, as the table keeps
    /// it (RULES.md D79). It is a chunk of its octets, or its directory,
    /// logged one at a time as it is made, before the row change naming it.
    /// Recovery keeps it as it reads it, whether its transaction commits
    /// or not, and frees at its end what no row names.
    LobPut {
        /// Its table.
        table: QualifiedName,
        /// The generation of the table's storage (`TableDesc::generation`).
        generation: u32,
        /// The object's id.
        id: u64,
        /// Its body, as the table keeps it (`engine/rows/lobs.rs`).
        body: Vec<u8>,
    },
    /// \[DESIGN\] The large objects of a table awaiting collection when
    /// the checkpoint holding every change before `through` was taken.
    /// Recovery from that checkpoint frees them, because the crash lost the
    /// collection (`db/checkpoint.rs`, RULES.md D79).
    LobStale {
        /// The position its checkpoint holds every change before.
        through: Lsn,
        /// The table.
        table: QualifiedName,
        /// The objects.
        ids: Vec<u64>,
    },
    /// A `<schema>` processed [X3.135-1986 §6.1].
    Schema {
        /// Its text.
        sql: String,
        /// The `<authorization identifier>` that owns it. It is its
        /// AUTHORIZATION, or the session's [ISO/IEC 9075:1992 §11.1 SR2b],
        /// which the text does not say.
        owner: String,
        /// Each table it created, and the engine it was placed in, which
        /// replaying the text alone would not know (RULES.md D25).
        engines: Vec<(String, String)>,
        /// The value of CURRENT_TIMESTAMP as it ran. It gives its instant,
        /// the timestamps of the descriptors it made [ISO/IEC 9075-2:2023
        /// §11.60 GR5], and the time zone displacement of a datetime it
        /// writes without one [ISO/IEC 9075:1992 §5.3 SR18]. That is the
        /// session's, or for the operator's, the database's.
        now: Now,
        /// \[DESIGN\] The epochs of the counters of the sequence generators
        /// it defined, in order (RULES.md D62).
        epochs: Vec<u64>,
        /// [XQuery §5.2.3] Whether the XQuery expressions it defines were
        /// typed statically, as XQUERY.STATIC_TYPING was for it, which
        /// replaying the text alone would not know (RULES.md D106).
        typed: bool,
    },
    /// \[EXTENSION\] An index created.
    CreateIndex {
        /// Its name.
        name: String,
        /// Its table.
        table: QualifiedName,
        /// The columns it is on, in order, of its key parts that are not
        /// among `expressions`.
        columns: Vec<String>,
        /// Its index method.
        method: String,
        /// \[EXTENSION\] The method's options it sets (RULES.md D41).
        options: Vec<(String, Value)>,
        /// \[EXTENSION\] Its key parts that are expressions, each its place
        /// in the key and its text (RULES.md D92).
        expressions: Vec<(usize, String)>,
    },
    /// \[EXTENSION\] An index's options changed (RULES.md D41).
    AlterIndex {
        /// Its name.
        name: String,
        /// The options it sets now.
        options: Vec<(String, Value)>,
    },
    /// \[EXTENSION\] An index dropped.
    DropIndex {
        /// Its name.
        name: String,
    },
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §11.10] A table altered by its
    /// transaction, its storage given a new generation, which the
    /// definitions hold once it commits.
    AlterTable {
        /// The table.
        table: QualifiedName,
        /// The `<alter table action>` as written.
        action: String,
        /// The schema of the names it writes without one, which is the
        /// session's default schema [ISO/IEC 9075:1992 §5.4 SR8b].
        schema: String,
        /// The displacement, in minutes, of a datetime it writes without
        /// one, which is the session's [ISO/IEC 9075:1992 §5.3 SR18].
        zone: i16,
        /// \[DESIGN\] The epochs of the counters of the identity column
        /// it added or restarted, in order (RULES.md D62, D63).
        epochs: Vec<u64>,
        /// [XQuery §5.2.3] Whether the XQuery expressions it defines were
        /// typed statically, as XQUERY.STATIC_TYPING was for it, which
        /// replaying the text alone would not know (RULES.md D106).
        typed: bool,
    },
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §11.2, §11.18, §11.20, §11.27,
    /// §11.35] A table, view, schema, domain or assertion dropped by its
    /// transaction, which the definitions hold once it commits.
    Drop {
        /// What was dropped.
        object: DropTarget,
        /// CASCADE was written, so what depends on it went with it.
        cascade: bool,
    },
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §11.3, §11.19, §11.21, §11.22,
    /// §11.34, §11.36, §11.37] A table, view, domain or assertion defined,
    /// a domain altered, or privileges granted or revoked, by a statement
    /// of its transaction (`ast::SchemaStatement`), which the definitions
    /// hold once it commits. It is made again from its text.
    Defined {
        /// The authorization identifier that ran it, which is the identifier
        /// of the top cell of its session's authorization stack.
        auth: String,
        /// [ISO/IEC 9075-2:2023 §4.42.1.2] The cell's role name, if it held
        /// a user identifier and a role. It is what CURRENT_ROLE named, and
        /// what a grantor of the cell is determined from [§12.8].
        role: Option<String>,
        /// The session's default schema as it ran.
        schema: String,
        /// The value of CURRENT_TIMESTAMP as it ran. It gives its instant,
        /// the timestamps of the descriptors it made [ISO/IEC 9075-2:2023
        /// §11.60 GR5], and the session's time zone displacement [ISO/IEC
        /// 9075:1992 §5.3 SR18].
        now: Now,
        /// Its text.
        sql: String,
        /// Of a table it created, the engine it was placed in and the
        /// generation of its storage, which replaying the text alone would
        /// not know (RULES.md D25).
        placed: Option<(String, u32)>,
        /// \[DESIGN\] The epochs of the counters of the sequence generators
        /// it defined or restarted, in order (RULES.md D62).
        epochs: Vec<u64>,
        /// [XQuery §5.2.3] Whether the XQuery expressions it defines were
        /// typed statically, as XQUERY.STATIC_TYPING was for it, which
        /// replaying the text alone would not know (RULES.md D106).
        typed: bool,
    },
    /// \[DESIGN\] (RULES.md D62) Where the counter of a sequence generator
    /// goes on after a crash. It is logged before the values it reserves
    /// are given out, outside any transaction [ISO/IEC 9075-2:2023 §4.29.1].
    Sequence {
        /// The sequence generator.
        name: QualifiedName,
        /// Its counter's epoch.
        epoch: u64,
        /// The current base value its counter goes on from.
        resume: i128,
    },
    /// \[DESIGN\] (RULES.md D36) A database setting set, outside any
    /// transaction.
    Setting {
        /// The setting's name.
        name: String,
        /// Its value, or none for its default again.
        value: Option<Value>,
    },
    /// \[EXTENSION\] A user created, or given a new verifier; or, with
    /// none, dropped (`db/users.rs`). Made outside any transaction.
    User {
        /// Its authorization identifier.
        name: String,
        /// Its verifier, as its credentials plug-in made it.
        verifier: Option<Vec<u8>>,
    },
    /// \[EXTENSION\] The database's owner set (`db/users.rs`). Made outside
    /// any transaction.
    Owner {
        /// The owner's authorization identifier.
        name: String,
    },
    /// \[EXTENSION\] A user allowed, or no more allowed, to create roles
    /// [ISO/IEC 9075-2:2023 §12.4, IW141] (`db/users.rs`). Made outside any
    /// transaction.
    RoleCreator {
        /// The user's authorization identifier.
        name: String,
        /// Whether it may.
        allowed: bool,
    },
    /// \[EXTENSION\] A user's limits set (`db/users/limits.rs`, RULES.md
    /// D1485). Made outside any transaction.
    UserLimits {
        /// The user's authorization identifier.
        name: String,
        /// Its limits, all of them.
        limits: crate::db::UserLimits,
    },
    /// \[EXTENSION\] The group of replicas keeping the database
    /// reconfigured to `members`, as ALTER DATABASE REPLICATION MEMBERS
    /// names them (RULES.md D57). It is the last record of its epoch,
    /// written only through a replicated log, and replayed as no change.
    Reconfiguration {
        /// The members, `number=host:port`, by commas.
        members: String,
    },
    /// [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §20.2, §20.3] A spatial
    /// reference system defined or dropped, or a geometry column
    /// registered or not, by a procedure in a transaction
    /// (`geometry/procedures.rs`).
    Spatial(crate::catalog::SpatialChange),
    /// \[DESIGN\] (RULES.md D1580) What an index trained, as its method
    /// writes it, which every replica's copy takes in place of training.
    Trained {
        /// The index.
        index: String,
        /// Its trained state, opaque to the log.
        state: Vec<u8>,
    },
    /// \[DESIGN\] (RULES.md D1584) Changes of an index's structure, as
    /// its method writes them, numbered on from `first`, which every
    /// replica's copy applies in place of making its own.
    Linked {
        /// The index.
        index: String,
        /// The number of the first change.
        first: u64,
        /// The changes, opaque to the log.
        deltas: Vec<u8>,
    },
}

/// A log record, which is a change and the transaction that made it.
#[derive(Debug, Clone)]
pub struct Record {
    /// The transaction.
    pub tx: TxId,
    /// What it did.
    pub change: Change,
}

impl Record {
    /// The record's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_into(&mut out);
        out
    }

    /// Appends the record's bytes to `out`, as `encode` gives them.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.put_u8(RECORD_VERSION);
        out.put_u8(self.change.kind());
        out.put_u64(self.tx);
        match &self.change {
            Change::Insert { table, generation, row, after } => put_row_change(out, (table, *generation, *row), &[after]),
            Change::InsertRows { .. } => batch::put_change(out, &self.change),
            Change::GroupLoaded(loaded) => groups::put_change(out, loaded),
            Change::Update { table, generation, row, before, after } => {
                images::put_update(out, (table, *generation, *row), before, after);
            }
            Change::Delete { table, generation, row, before } => put_row_change(out, (table, *generation, *row), &[before]),
            Change::Commit { at, wall, floor } => marks::put_commit(out, *at, *wall, *floor),
            Change::RestorePoint { name, wall } => marks::put_point(out, name, *wall),
            Change::Abort { at } => out.put_u64(*at),
            Change::Checkpoint => {}
            Change::StatementUndone { from } => out.put_u64(from.0),
            Change::Stale { through, index, row, key } => {
                out.put_u64(through.0);
                out.put_str(index);
                out.put_u64(*row);
                put_row(out, key);
            }
            Change::LobPut { .. } | Change::LobStale { .. } => put_lob_change(out, &self.change),
            Change::Schema { sql, owner, engines, now, epochs, typed } => {
                put_schema(out, (owner, sql, *now), (engines, epochs), *typed);
            }
            Change::Defined { auth, role, schema, now, sql, placed, epochs, typed } => {
                put_defined(out, ((auth, role.as_deref()), schema, sql, *now), placed.as_ref(), epochs, *typed);
            }
            Change::Sequence { name, epoch, resume } => put_sequence(out, name, *epoch, *resume),
            Change::CreateIndex { .. } => put_create_index(out, &self.change),
            Change::AlterIndex { name, options } => {
                out.put_str(name);
                put_options(out, options);
            }
            Change::DropIndex { name } | Change::Owner { name } | Change::Reconfiguration { members: name } => out.put_str(name),
            Change::Drop { object, cascade } => put_dropped(out, object, *cascade),
            Change::AlterTable { table, action, schema, zone, epochs, typed } => {
                put_altered(out, (table, action, schema, *zone), epochs, *typed);
            }
            Change::Setting { name, value } => {
                out.put_str(name);
                put_value(out, value.as_ref().unwrap_or(&Value::Null));
            }
            Change::User { name, verifier } => put_user(out, name, verifier.as_deref()),
            Change::RoleCreator { name, allowed } => put_creator(out, name, *allowed),
            Change::UserLimits { name, limits } => crate::db::put_limits(out, name, limits),
            Change::Spatial(change) => crate::catalog::codec::put_spatial_change(out, change),
            Change::Trained { index, state } => definitions::put_trained(out, index, state),
            Change::Linked { index, first, deltas } => definitions::put_linked(out, index, *first, deltas),
        }
    }

    /// The record `bytes` hold.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if they are not a whole record of this format. They may
    /// be too short, too long, of another version or an unknown kind, or
    /// hold a malformed field.
    pub fn decode(bytes: &[u8], types: &TypeRegistry) -> Result<Record> {
        let mut r = Reader::new(bytes, "log record").with_types(types);
        let version = r.u8()?;
        if version != RECORD_VERSION {
            return Err(SqlError::new(
                Code::Corrupt,
                format!("[DESIGN] a log record is of format version {version}, and only {RECORD_VERSION} is known"),
            ));
        }
        let tag = r.u8()?;
        let tx = r.u64()?;
        let change = match tag {
            INSERT => Change::Insert { table: table(&mut r)?, generation: r.u32()?, row: r.u64()?, after: row(&mut r)? },
            INSERT_ROWS => batch::rows_change(&mut r)?,
            GROUP_LOADED => groups::loaded_change(&mut r)?,
            UPDATE => images::update(&mut r)?,
            DELETE => Change::Delete { table: table(&mut r)?, generation: r.u32()?, row: r.u64()?, before: row(&mut r)? },
            COMMIT => marks::commit(&mut r)?,
            RESTORE_POINT => marks::point(&mut r)?,
            ABORT => Change::Abort { at: r.u64()? },
            CHECKPOINT => Change::Checkpoint,
            STATEMENT_UNDONE => Change::StatementUndone { from: Lsn(r.u64()?) },
            STALE => Change::Stale { through: Lsn(r.u64()?), index: r.str()?, row: r.u64()?, key: row(&mut r)? },
            LOB_PUT | LOB_STALE => lob_change(&mut r, tag)?,
            SCHEMA => schema(&mut r)?,
            DEFINED => defined(&mut r)?,
            SEQUENCE => sequence(&mut r)?,
            CREATE_INDEX => create_index(&mut r)?,
            ALTER_INDEX => Change::AlterIndex { name: r.str()?, options: options(&mut r)? },
            DROP_INDEX => Change::DropIndex { name: r.str()? },
            DROP => Change::Drop { object: dropped(&mut r)?, cascade: r.u8()? != 0 },
            ALTER_TABLE => {
                let (table, action, schema, zone) = (table(&mut r)?, r.str()?, r.str()?, zone(&mut r)?);
                Change::AlterTable { table, action, schema, zone, epochs: definitions::epochs(&mut r)?, typed: r.u8()? != 0 }
            }
            // No setting takes the null value, which stands for the default.
            SETTING => Change::Setting { name: r.str()?, value: Some(value(&mut r)?).filter(|v| !v.is_null()) },
            USER => user(&mut r)?,
            OWNER => Change::Owner { name: r.str()? },
            ROLE_CREATOR => Change::RoleCreator { name: r.str()?, allowed: r.u8()? != 0 },
            USER_LIMITS => Change::UserLimits { name: r.str()?, limits: crate::db::user_limits(&mut r)? },
            RECONFIGURATION => Change::Reconfiguration { members: r.str()? },
            SPATIAL => Change::Spatial(crate::catalog::codec::spatial_change(&mut r)?),
            TRAINED => Change::Trained { index: r.str()?, state: r.bytes()?.to_vec() },
            LINKED => Change::Linked { index: r.str()?, first: r.u64()?, deltas: r.bytes()?.to_vec() },
            other => return Err(r.corrupt(&format!("no kind of record has tag {other}"))),
        };
        r.finish()?;
        Ok(Record { tx, change })
    }
}

/// A time zone displacement, in minutes, as `put_i128` wrote it.
pub(super) fn zone(r: &mut Reader<'_>) -> Result<i16> {
    let minutes = r.i128()?;
    i16::try_from(minutes).map_err(|_| r.corrupt("a time zone displacement is out of range"))
}

/// Writes a statement's CURRENT_TIMESTAMP, its displacement and then its instant.
pub(super) fn put_now(out: &mut Vec<u8>, now: Now) {
    out.put_i128(i128::from(now.zone));
    out.put_i128(i128::from(now.utc));
}

/// What `put_now` wrote.
pub(super) fn now(r: &mut Reader<'_>) -> Result<Now> {
    let zone = zone(r)?;
    let utc = i64::try_from(r.i128()?).map_err(|_| r.corrupt("an instant is out of range"))?;
    Ok(Now { utc, zone })
}

/// Writes a row change's table, generation and row id, then its images.
fn put_row_change(out: &mut Vec<u8>, (table, generation, row): (&QualifiedName, u32, RowId), images: &[&Row]) {
    put_table(out, table);
    out.put_u32(generation);
    out.put_u64(row);
    for image in images {
        put_row(out, image);
    }
}

/// Writes a table's name, its authorization identifier and then its identifier.
pub(super) fn put_table(out: &mut Vec<u8>, table: &QualifiedName) {
    out.put_str(&table.auth);
    out.put_str(&table.ident);
}

/// The table's name `put_table` wrote.
pub(super) fn table(r: &mut Reader<'_>) -> Result<QualifiedName> {
    Ok(QualifiedName { auth: r.str()?, ident: r.str()? })
}

// Unit tests of every kind of record read back as written, and of what is
// not a record refused (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
