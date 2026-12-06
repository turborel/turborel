//! \[EXTENSION\] One database's share of a server (RULES.md D1551). It is the
//! database, the authenticators its clients prove who they are by, its
//! workers, what it shows of its connections and the logins it checks.
//! Each database a server serves has its own, so its statements wait for
//! its own SERVER.WORKERS, its logins are slowed by its own failures, its
//! users are checked by its own credentials, and END CONNECTION in it
//! reaches its own connections alone.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use turborel::db::Database;
use turborel::error::Result;
use turborel::settings::ON;
use turborel::value::Value;

use super::Opened;
use crate::auth::Authenticator;
use crate::limit::Limit;
use crate::logins::Logins;
use crate::password::Pbkdf2;
use crate::settings::declare;
use crate::shown::{self, Operator, Shown};

/// \[DESIGN\] How often a database being closed ends its connections
/// again, until none is left. One that began to log in to it as it was
/// told to close is ended so too. The period is that of a wait for a lock
/// (RULES.md D3936), as an operator's ending cancels a statement again
/// (`native.rs`), and a statement sees no cancel sooner than that.
const SHUT_AGAIN: Duration = turborel::txn::STOP_POLL;

/// \[DESIGN\] Makes `db` one a server serves. The server's settings are
/// declared on it, unless they are already. Its passwords' verifiers for
/// the users SQL creates are made as they say (`password::Pbkdf2`, told
/// SERVER.PASSWORD_ITERATIONS as it changes). Its tables, CONNECTIONS,
/// SERVER and CONNECTION_ATTRIBUTES, and what END and CANCEL CONNECTION
/// reach its connections by (`Operator`), are registered with it
/// (`shown.rs`), in place of any of a server before. It gives what shows
/// its connections.
///
/// # Errors
///
/// As `settings::declare`, registering a system table or setting a
/// plug-in fails.
pub(crate) fn serving(db: &Database) -> Result<Arc<Shown>> {
    declare(db)?;
    // A row's second writer waits for the first to end, as clients of a
    // server expect, and deadlocks are refused (RULES.md D28).
    db.set_setting_default("LOCKS.WAIT", &Value::Char(ON.into()))?;
    db.set_credentials(Box::new(Pbkdf2::of(db)))?;
    let shown = Arc::new(Shown::default());
    db.register_system_table(Box::new(shown::Connections(Arc::clone(&shown))))?;
    db.register_system_table(Box::new(shown::Server(Arc::clone(&shown), db.ended_counts(), db.counting())))?;
    db.register_system_table(Box::new(shown::ConnectionAttributes(Arc::clone(&shown))))?;
    db.register_system_table(Box::new(shown::StatementProgress(Arc::clone(&shown))))?;
    db.replace_scalar_function(Box::new(shown::QueryAttribute(Arc::clone(&shown.requests))))?;
    db.set_served_connections(Box::new(Operator::of(&shown)))?;
    Ok(shown)
}

/// One database's share of its server.
pub(crate) struct Served {
    pub(crate) db: Database,
    /// Its name, none for the server's default.
    pub(crate) name: Option<String>,
    pub(crate) authenticators: Vec<Arc<dyn Authenticator>>,
    /// Its statements running, at most its SERVER.WORKERS.
    pub(crate) workers: Arc<Limit>,
    pub(crate) shown: Arc<Shown>,
    pub(crate) logins: Arc<Logins>,
    /// Whether it is being closed, so no connection enters it.
    closing: AtomicBool,
}

impl Served {
    /// The server's default database, `db`, its `authenticators`, what
    /// shows its connections and the logins it checks.
    pub(crate) fn default_of(
        db: Database,
        authenticators: Vec<Arc<dyn Authenticator>>,
        (shown, logins): (Arc<Shown>, Arc<Logins>),
    ) -> Arc<Served> {
        Arc::new(Served {
            db,
            name: None,
            authenticators,
            workers: Arc::clone(&shown.workers),
            shown,
            logins,
            closing: AtomicBool::new(false),
        })
    }

    /// `opened`, served as the database `name` (`serving`).
    ///
    /// # Errors
    ///
    /// As `serving`'s.
    pub(super) fn named(name: &str, opened: Opened) -> Result<Arc<Served>> {
        let shown = serving(&opened.database)?;
        Ok(Arc::new(Served {
            db: opened.database,
            name: Some(name.to_owned()),
            authenticators: opened.authenticators,
            workers: Arc::clone(&shown.workers),
            shown,
            logins: Arc::default(),
            closing: AtomicBool::new(false),
        }))
    }

    /// Whether it is being closed.
    pub(crate) fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    /// Takes no connection from now on, ends each it has, and returns once
    /// none is left. A connection that enters it shows itself before it
    /// looks whether the database is closing (`entered.rs`), and the flag
    /// is set here before the connections are ended, so each is either
    /// ended here or turns itself away.
    pub(super) fn shut(&self) {
        self.closing.store(true, Ordering::SeqCst);
        loop {
            self.shown.end_every();
            if self.shown.connections() == 0 {
                return;
            }
            std::thread::sleep(SHUT_AGAIN);
        }
    }
}
