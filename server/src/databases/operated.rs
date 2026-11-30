//! \[EXTENSION\] OPEN DATABASE and CLOSE DATABASE reach the databases a
//! server serves through its default (RULES.md D1552), and SERVER.DATABASES
//! is told the server as it changes (RULES.md D1551). What the default
//! holds of them is weak, so the default does not keep them, nor they it,
//! once the server is gone.

use std::sync::Weak;

use turborel::db::ServedDatabases;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::settings::{Configurable, Settings};
use turborel::value::Value;

use super::listed::DATABASES;
use super::{Databases, Registry};

/// The name the server's databases go by in diagnostics.
const SERVED: &str = "server databases";

/// What the default database reaches its server's databases by.
pub(super) struct Operated(pub(super) Weak<Registry>);

impl Operated {
    /// The databases, while their server is.
    ///
    /// # Errors
    ///
    /// SQLSTATE 08003 once the server is gone.
    fn databases(&self) -> Result<Databases> {
        self.0.upgrade().map(Databases).ok_or_else(|| {
            SqlError::new(Code::Connection, "[EXTENSION] no server serves this database now, so it opens and closes no other")
                .with_state(SqlState::CONNECTION_DOES_NOT_EXIST)
        })
    }
}

impl ServedDatabases for Operated {
    fn name(&self) -> &'static str {
        SERVED
    }

    fn configurable(&self) -> Option<&dyn Configurable> {
        Some(self)
    }

    fn open(&self, name: &str) -> Result<()> {
        self.databases()?.open(name)
    }

    fn close(&self, name: &str) -> Result<()> {
        self.databases()?.close(name)
    }
}

impl Configurable for Operated {
    /// SERVER.DATABASES, as it is now, given to the server, which opens and
    /// closes the databases as it says on a task of its own. Nothing waits
    /// here, as the database telling it may be setting it.
    fn configure(&self, settings: &Settings) {
        let Some(registry) = self.0.upgrade() else { return };
        let Some(key) = settings.key(DATABASES) else { return };
        let Value::Char(text) = settings.get(key) else { return };
        let text = text.to_string();
        registry.listed.send_if_modified(|was| {
            let changed = *was != text;
            if changed {
                *was = text;
            }
            changed
        });
    }
}
