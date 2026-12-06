//! \[DESIGN\] A log record read back from its bytes (RULES.md D25), every
//! kind as `record.rs` writes it.

use std::sync::Arc;

use super::definitions::{self, create_index, defined, dropped, options, schema, sequence};
use super::kinds::{
    ABORT, ALTER_INDEX, ALTER_TABLE, CHECKPOINT, COMMIT, CREATE_INDEX, DEFINED, DELETE, DROP, DROP_INDEX, FORGOTTEN, GROUP_LOADED, INSERT,
    INSERT_ROWS, LINKED, LOB_PUT, LOB_STALE, OWNER, PREPARED, RANGE_RESTORED, RECONFIGURATION, RESTORE_POINT, ROLE_CREATOR, SCHEMA,
    SEQUENCE, SETTING, SPATIAL, STALE, STATEMENT_LOGGED, STATEMENT_UNDONE, TRAINED, UPDATE, USER, USER_LIMITS, USER_PROTECTED, USER_ROLE,
    USER_SIGN_IN, USER_STATEMENT_LOG,
};
use super::lobs::lob_change;
use super::{Change, RECORD_VERSION, Record, batch, groups, images, marks, table};
use crate::bytes::Reader;
use crate::error::{Code, Result, SqlError};
use crate::log::Lsn;
use crate::value::codec::{row, value};
use crate::value::types::TypeRegistry;

impl Record {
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
            RANGE_RESTORED => marks::restored(&mut r)?,
            ABORT => Change::Abort { at: r.u64()? },
            PREPARED | FORGOTTEN => marks::branched(&mut r, tag)?,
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
            ALTER_TABLE => definitions::altered(&mut r)?,
            // No setting takes the null value, which stands for the default.
            SETTING => Change::Setting { name: r.str()?, value: Some(value(&mut r)?).filter(|v| !v.is_null()) },
            USER => crate::db::user_change(&mut r)?,
            OWNER => Change::Owner { name: r.str()? },
            ROLE_CREATOR => Change::RoleCreator { name: r.str()?, allowed: r.u8()? != 0 },
            USER_LIMITS => Change::UserLimits { name: r.str()?, limits: crate::db::user_limits(&mut r)? },
            USER_ROLE => crate::db::default_role_change(&mut r)?,
            USER_SIGN_IN => crate::db::sign_in_change(&mut r)?,
            USER_PROTECTED => Change::UserProtected { name: r.str()?, protected: r.u8()? != 0 },
            USER_STATEMENT_LOG => crate::db::statement_log_change(&mut r)?,
            STATEMENT_LOGGED => Change::StatementLogged(Arc::new(crate::db::logged(&mut r)?)),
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
