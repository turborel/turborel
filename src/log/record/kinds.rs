//! \[DESIGN\] The kinds of log record (RULES.md D25, D57). Here are the tag
//! each is written with, and `KINDS`, which lists every one. Whatever must
//! handle each kind is checked against it. That is recovery's replay, and
//! the tests that a statement writes each and that replaying it gives what
//! the statement did.

use super::Change;

/// The tags of the kinds of record.
pub(super) const INSERT: u8 = 1;
pub(super) const UPDATE: u8 = 2;
pub(super) const DELETE: u8 = 3;
pub(super) const COMMIT: u8 = 4;
pub(super) const ABORT: u8 = 5;
pub(super) const SCHEMA: u8 = 6;
pub(super) const CREATE_INDEX: u8 = 7;
pub(super) const STATEMENT_UNDONE: u8 = 8;
pub(super) const CHECKPOINT: u8 = 9;
pub(super) const DROP_INDEX: u8 = 10;
pub(super) const DROP: u8 = 11;
pub(super) const ALTER_TABLE: u8 = 12;
pub(super) const SETTING: u8 = 13;
pub(super) const ALTER_INDEX: u8 = 14;
pub(super) const STALE: u8 = 15;
pub(super) const USER: u8 = 16;
pub(super) const OWNER: u8 = 17;
pub(super) const DEFINED: u8 = 18;
pub(super) const RECONFIGURATION: u8 = 19;
pub(super) const SEQUENCE: u8 = 20;
pub(super) const ROLE_CREATOR: u8 = 21;
pub(super) const LOB_PUT: u8 = 22;
pub(super) const LOB_STALE: u8 = 23;
/// [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §20] A spatial catalog change.
pub(super) const SPATIAL: u8 = 24;
/// \[EXTENSION\] A restore point (RULES.md D164).
pub(super) const RESTORE_POINT: u8 = 25;
/// \[EXTENSION\] Rows inserted together (RULES.md D530).
pub(super) const INSERT_ROWS: u8 = 26;
/// \[EXTENSION\] A load's group (RULES.md D1146).
pub(super) const GROUP_LOADED: u8 = 27;
/// \[EXTENSION\] A user's limits (RULES.md D1485).
pub(super) const USER_LIMITS: u8 = 28;
/// \[DESIGN\] What an index trained (RULES.md D1580).
pub(super) const TRAINED: u8 = 29;
/// \[DESIGN\] Changes of an index's structure (RULES.md D1584).
pub(super) const LINKED: u8 = 30;
/// \[EXTENSION\] A user's default role (RULES.md D2602).
pub(super) const USER_ROLE: u8 = 31;
/// \[EXTENSION\] How a user signs in (RULES.md D2730).
pub(super) const USER_SIGN_IN: u8 = 32;
/// \[EXTENSION\] A user protected by the owner, or no more (RULES.md D3063).
pub(super) const USER_PROTECTED: u8 = 33;
/// \[EXTENSION\] A user's log of statements turned on or off (RULES.md
/// D2981).
pub(super) const USER_STATEMENT_LOG: u8 = 34;
/// \[EXTENSION\] A statement of a user whose log is on (RULES.md D2984).
pub(super) const STATEMENT_LOGGED: u8 = 35;
/// \[EXTENSION\] A range restored in place from here on, written by its
/// page node (RULES.md D3751).
pub(super) const RANGE_RESTORED: u8 = 36;
/// \[EXTENSION\] A branch of a transaction over ranges prepared (RULES.md
/// D3776).
pub(super) const PREPARED: u8 = 37;
/// \[EXTENSION\] A transaction over ranges whose every branch learned its
/// decision, forgotten by its anchor range (RULES.md D3777).
pub(super) const FORGOTTEN: u8 = 38;
/// \[EXTENSION\] A range's bounds, or the catalog it took of its source
/// (RULES.md D4190, D3791).
pub(super) const RANGED: u8 = 39;

/// \[DESIGN\] The tag of every kind of record, in tag order (RULES.md
/// D57). A kind added gets its tag in `Change::kind`, whose match has no
/// wildcard, so it does not compile until it has one. A test fails until
/// its tag is listed here, because `Record::decode` then reads a tag this
/// does not list.
pub const KINDS: [u8; 39] = [
    INSERT,
    UPDATE,
    DELETE,
    COMMIT,
    ABORT,
    SCHEMA,
    CREATE_INDEX,
    STATEMENT_UNDONE,
    CHECKPOINT,
    DROP_INDEX,
    DROP,
    ALTER_TABLE,
    SETTING,
    ALTER_INDEX,
    STALE,
    USER,
    OWNER,
    DEFINED,
    RECONFIGURATION,
    SEQUENCE,
    ROLE_CREATOR,
    LOB_PUT,
    LOB_STALE,
    SPATIAL,
    RESTORE_POINT,
    INSERT_ROWS,
    GROUP_LOADED,
    USER_LIMITS,
    TRAINED,
    LINKED,
    USER_ROLE,
    USER_SIGN_IN,
    USER_PROTECTED,
    USER_STATEMENT_LOG,
    STATEMENT_LOGGED,
    RANGE_RESTORED,
    PREPARED,
    FORGOTTEN,
    RANGED,
];

/// \[DESIGN\] The kinds written only through a replicated log (RULES.md
/// D57, D3751). A database alone writes none. So the tests of the core's
/// own statements cover every kind but these, and the replication crate's
/// and the cluster's tests cover these.
pub const REPLICATED: [u8; 2] = [RECONFIGURATION, RANGE_RESTORED];

impl Change {
    /// \[DESIGN\] The tag of its kind, as its record is written. It is one
    /// of `KINDS`.
    pub fn kind(&self) -> u8 {
        match self {
            Change::Insert { .. } => INSERT,
            Change::InsertRows { .. } => INSERT_ROWS,
            Change::GroupLoaded(_) => GROUP_LOADED,
            Change::Update { .. } => UPDATE,
            Change::Delete { .. } => DELETE,
            Change::Commit { .. } => COMMIT,
            Change::Abort { .. } => ABORT,
            Change::Prepared { .. } => PREPARED,
            Change::Forgotten { .. } => FORGOTTEN,
            Change::Checkpoint => CHECKPOINT,
            Change::StatementUndone { .. } => STATEMENT_UNDONE,
            Change::Stale { .. } => STALE,
            Change::LobPut { .. } => LOB_PUT,
            Change::LobStale { .. } => LOB_STALE,
            Change::Schema { .. } => SCHEMA,
            Change::Defined { .. } => DEFINED,
            Change::CreateIndex { .. } => CREATE_INDEX,
            Change::DropIndex { .. } => DROP_INDEX,
            Change::AlterIndex { .. } => ALTER_INDEX,
            Change::Drop { .. } => DROP,
            Change::AlterTable { .. } => ALTER_TABLE,
            Change::Setting { .. } => SETTING,
            Change::User { .. } => USER,
            Change::Owner { .. } => OWNER,
            Change::Reconfiguration { .. } => RECONFIGURATION,
            Change::Sequence { .. } => SEQUENCE,
            Change::RoleCreator { .. } => ROLE_CREATOR,
            Change::UserLimits { .. } => USER_LIMITS,
            Change::UserRole { .. } => USER_ROLE,
            Change::UserSignIn { .. } => USER_SIGN_IN,
            Change::UserProtected { .. } => USER_PROTECTED,
            Change::UserStatementLog { .. } => USER_STATEMENT_LOG,
            Change::StatementLogged(_) => STATEMENT_LOGGED,
            Change::Spatial(_) => SPATIAL,
            Change::RestorePoint { .. } => RESTORE_POINT,
            Change::RangeRestored { .. } => RANGE_RESTORED,
            Change::Trained { .. } => TRAINED,
            Change::Linked { .. } => LINKED,
            Change::Ranged(_) => RANGED,
        }
    }
}
