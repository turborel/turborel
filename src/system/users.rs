//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.USERS shows
//! the users (RULES.md D43). It is an object "associated with
//! INFORMATION_SCHEMA" this implementation adds. The database's owner and
//! a holder of MONITOR see every user (RULES.md D3524), a holder of
//! USER_ADMIN itself and the users it manages (RULES.md D2747), and any
//! other user sees only itself. No verifier is shown.
//! CREATE_ROLE tells whether the user may create a role
//! [ISO/IEC 9075-2:2023 §12.4 AR1, IW141]. CONNECTION_LIMIT,
//! STATEMENT_LIMIT and WORKER_LIMIT are its limits, each null where it has
//! none (RULES.md D1485). SIGN_IN is how it signs in, PASSWORD,
//! CERTIFICATE or PASSWORD OR CERTIFICATE (RULES.md D2730). DEFAULT_ROLE is
//! the role its sessions start with, null where it has none (RULES.md
//! D2604). CERTIFICATE_CUTOFF is the instant before which its certificates
//! were issued that sign it in no more, in UTC, null where it keeps none
//! (RULES.md D3024). PROTECTED tells whether the owner protects it from
//! every holder of USER_ADMIN (RULES.md D3064), STATEMENT_LOG whether
//! the log of its statements is on (RULES.md D2987), and PINNED whether the
//! node's USERS.PINNED pins it (RULES.md D3523). REMARKS is the remark
//! COMMENT ON USER set (RULES.md D3585).

use super::{Seen, SystemTable, count, counted, identifier, remark, remarks_column, text, text_column, yes};
use crate::catalog::{ColumnDesc, CommentKey, CommentKind};
use crate::error::Result;
use crate::storage::Row;
use crate::value::datetime::{Moment, utc_of_unix};
use crate::value::{DataType, Datetime, Value};

/// The column of a user's certificate cutoff.
const CUTOFF: &str = "CERTIFICATE_CUTOFF";
/// The digits of the seconds' fraction of a cutoff shown, to the
/// microsecond it is kept to.
const PRECISION: u8 = 6;

/// A cutoff's value, `micros` from the Unix epoch, as a TIMESTAMP WITH TIME
/// ZONE in UTC.
fn instant(micros: i64) -> Value {
    Value::Datetime(Datetime { moment: Moment::Timestamp, utc: utc_of_unix(micros), zone: 0, zoned: true, precision: PRECISION })
}

/// \[EXTENSION\] INFORMATION_SCHEMA.USERS. A row is each user the session's
/// identifier may see, whether it owns the database, whether it may
/// create a role, its limits, how it signs in, its default role, its
/// certificate cutoff, whether the owner protects it, whether its log of
/// statements is on, whether the node pins it, and its remark.
pub(super) struct Users;

impl SystemTable for Users {
    fn name(&self) -> &'static str {
        "USERS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            identifier("USER_NAME", true),
            text_column(("IS_OWNER", 3), true),
            text_column(("CREATE_ROLE", 3), true),
            counted("CONNECTION_LIMIT", false),
            counted("STATEMENT_LIMIT", false),
            counted("WORKER_LIMIT", false),
            text_column(("SIGN_IN", crate::db::SignIn::LONGEST), true),
            identifier("DEFAULT_ROLE", false),
            ColumnDesc { data_type: DataType::Timestamp { precision: u32::from(PRECISION), zoned: true }, ..counted(CUTOFF, false) },
            text_column(("PROTECTED", 3), true),
            text_column(("STATEMENT_LOG", 3), true),
            text_column(("PINNED", 3), true),
            remarks_column(),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let owner = seen.state.users.owner();
        // The owner sees every user, and [EXTENSION] a holder of USER_ADMIN
        // the users it manages and reaches (RULES.md D2747, D3065). A
        // holder of MONITOR sees every user too, as it sees every session
        // (RULES.md D3524).
        let monitors = seen.may_monitor();
        let seen_users = seen.state.users.entries().filter(|(name, _)| name.as_str() == seen.auth || seen.manages(name) || monitors);
        let users = &seen.state.users;
        let limit = |most: Option<u32>| most.map_or(Value::Null, count);
        Ok(seen_users
            .map(|(name, _)| {
                let limits = users.limits_of(name);
                vec![
                    text(name),
                    yes(owner == Some(name.as_str())),
                    yes(users.creates_roles(name)),
                    limit(limits.connections),
                    limit(limits.statements),
                    limit(limits.workers),
                    users.sign_in_of(name).map_or(Value::Null, |w| text(w.words())),
                    users.default_role(name).map_or(Value::Null, text),
                    users.cutoff_of(name).map_or(Value::Null, instant),
                    yes(users.protected(name)),
                    yes(users.logs_statements(name)),
                    yes(seen.state.pinned(name)),
                    remark(seen, &CommentKey::unqualified(CommentKind::User, name)),
                ]
            })
            .collect())
    }
}
