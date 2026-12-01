//! \[EXTENSION\] A connection entering the database its Hello names (RULES.md
//! D1550, D1551). It is served on that database's services from then on,
//! and shown by it alone. A Hello that names none is of the default. One
//! that names a database the server does not serve, or one being closed,
//! is refused before anything of its credentials is looked at.

use turborel::error::{Code, Result, SqlError, SqlState};

use super::listed::folded;
use crate::server::Services;
use crate::shown::{Listed, Present};

/// A connection's database, as its Hello named it.
pub(crate) struct Entered {
    /// The services of the database.
    pub(crate) services: Services,
    /// Its row of the database's CONNECTIONS.
    pub(crate) present: Present,
    /// What takes that row out, once dropped as the connection ends, if
    /// it was moved from the default's. A row of the default's goes as the
    /// stream's hold drops (`holding.rs`). It is held, never read.
    _listed: Option<Listed>,
}

/// The refusal of a Hello naming `name`, a database not served (SQLSTATE
/// 08004).
fn not_served(name: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] this server serves no database {name} now"))
        .with_state(SqlState::CONNECTION_REJECTED)
}

/// The database `database` names, of `home`'s server, entered by the
/// connection shown by `present`. Its row moves to that database's
/// CONNECTIONS, and then, if the database is being closed, the connection
/// is refused, so no connection enters a database once its closing has
/// ended the connections it had (`Served::shut`).
///
/// # Errors
///
/// SQLSTATE 08004 if `database` is no identifier, or names no database the
/// server serves, or one being closed.
pub(crate) fn entered(home: &Services, present: &Present, database: Option<&str>) -> Result<Entered> {
    let Some(written) = database else {
        return Ok(Entered { services: home.clone(), present: present.clone(), _listed: None });
    };
    let name = folded(written)
        .map_err(|e| SqlError::new(Code::Connection, format!("[EXTENSION] {}", e.msg)).with_state(SqlState::CONNECTION_REJECTED))?;
    let services = home.named(&name).ok_or_else(|| not_served(&name))?;
    let (moved, listed) = present.moved(&services.served().shown);
    if services.served().is_closing() {
        drop((moved, listed));
        return Err(not_served(&name));
    }
    Ok(Entered { services, present: moved, _listed: Some(listed) })
}
