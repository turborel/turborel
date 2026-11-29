//! \[DESIGN\] Session status (RULES.md D190). A client granted `status` is
//! sent a Status of each of its session's settings as the session begins,
//! before Ready or a Reset's Complete. It is sent one of each setting a
//! statement changed, before that statement's completion. So
//! `setting(name)` on the client reads what the session runs with, at no
//! round trip.
//!
//! The settings are the session's authorization identifier and its default
//! schema. They tell whether its transaction is READ ONLY, and whether its
//! server takes no changes, as a replica following its group does. They
//! hold the catalog's name, whether its user is the database's owner, and
//! the server's version. They hold every setting a session may set for
//! itself, SESSION.TIME_ZONE and TRANSACTION.ISOLATION among them.
//!
//! After a statement, only what it could have changed is looked at. That
//! is the identifier, the schema, the access mode, and the server's role,
//! which a promotion changes. Whether the user is the owner is looked at
//! only once the identifier changed. The settings the session set or reset
//! since are looked at too. A statement that changes nothing so costs a few
//! comparisons.

use turborel::ast::AccessMode;
use turborel::db::Session;
use turborel::value::Value;
use turborel_protocol::Reply;

/// The status of the session's current authorization identifier.
pub const AUTHORIZATION: &str = "AUTHORIZATION";
/// The status of the session's default schema.
pub const SCHEMA: &str = "SCHEMA";
/// The status of whether the session's transaction is READ ONLY, YES or NO.
pub const READ_ONLY: &str = "READ_ONLY";
/// The status of the database's catalog name, an identifier, never null
/// nor empty, as CATALOG.NAME takes no other value (RULES.md D397).
pub const CATALOG: &str = "CATALOG";
/// The status of whether the session's user is the database's owner, YES
/// or NO.
pub const OWNER: &str = "OWNER";
/// The setting of the catalog's name.
const CATALOG_NAME: &str = "CATALOG.NAME";
/// The status of the server's product and version.
pub const SERVER_VERSION: &str = "SERVER_VERSION";
/// The status of whether the server takes no changes. It is YES of a
/// replica following its group, so a client tells a primary from a replica
/// with no query (RULES.md D190, D201).
pub const SERVER_READ_ONLY: &str = "SERVER_READ_ONLY";
/// The words of a status of yes or no.
const YES: &str = "YES";
const NO: &str = "NO";

/// Whether `session`'s user is its database's owner.
fn owner(session: &Session) -> &'static str {
    if session.is_owner() { YES } else { NO }
}

/// Whether `session`'s server takes no changes.
fn server_read_only(session: &Session) -> &'static str {
    if session.takes_changes() { NO } else { YES }
}

/// What the client was last told of each setting, in the order first told.
#[derive(Debug, Default)]
pub(super) struct Status {
    told: Vec<(String, String)>,
    /// The names of the settings the session had set for itself, as last
    /// looked at.
    own: Vec<String>,
}

/// `value` as a status, as SQL writes it, and empty for a null.
fn text(value: &Value) -> String {
    if value.is_null() { String::new() } else { value.to_string() }
}

/// Whether `session`'s transaction is READ ONLY.
fn read_only(session: &Session) -> &'static str {
    let access = session.transaction_mode().map(|mode| mode.access);
    if access == Some(AccessMode::ReadOnly) { YES } else { NO }
}

impl Status {
    /// The Status of each of `session`'s settings as it begins, all told.
    pub(super) fn begun(&mut self, session: &Session) -> Vec<Reply> {
        *self = Status::default();
        let mut now = vec![
            (SERVER_VERSION.to_owned(), turborel::product()),
            (AUTHORIZATION.to_owned(), session.current_authorization()),
            (SCHEMA.to_owned(), session.default_schema()),
            (READ_ONLY.to_owned(), read_only(session).to_owned()),
            (SERVER_READ_ONLY.to_owned(), server_read_only(session).to_owned()),
            (CATALOG.to_owned(), session.setting(CATALOG_NAME).map(|v| text(&v)).unwrap_or_default()),
            (OWNER.to_owned(), owner(session).to_owned()),
        ];
        let listed = session.settings().unwrap_or_default();
        now.extend(listed.into_iter().filter(|l| l.definition.per_session).map(|l| (l.definition.name, text(&l.value))));
        self.own = session.own_settings().into_iter().map(|(name, _)| name).collect();
        now.into_iter().filter_map(|(name, value)| self.tell(name, value)).collect()
    }

    /// The Status of each of `session`'s settings a statement changed
    /// since the client was last told.
    pub(super) fn changed(&mut self, session: &Session) -> Vec<Reply> {
        let authorization = session.current_authorization();
        let was = self.told.iter().find(|(n, _)| n == AUTHORIZATION).map(|(_, v)| v.as_str());
        // Whose the session is changes with its identifier alone, so the
        // owner is looked at only then.
        let renamed = was != Some(authorization.as_str());
        let mut now = vec![
            (AUTHORIZATION.to_owned(), authorization),
            (SCHEMA.to_owned(), session.default_schema()),
            (READ_ONLY.to_owned(), read_only(session).to_owned()),
            (SERVER_READ_ONLY.to_owned(), server_read_only(session).to_owned()),
        ];
        if renamed {
            now.push((OWNER.to_owned(), owner(session).to_owned()));
        }
        let own = session.own_settings();
        // A setting reset takes the database's value again.
        for name in &self.own {
            if !own.iter().any(|(n, _)| n == name) {
                now.push((name.clone(), session.setting(name).map(|v| text(&v)).unwrap_or_default()));
            }
        }
        self.own = own.iter().map(|(name, _)| name.clone()).collect();
        now.extend(own.into_iter().map(|(name, value)| (name, text(&value))));
        now.into_iter().filter_map(|(name, value)| self.tell(name, value)).collect()
    }

    /// The Status of `name` at `value`, if the client was told otherwise.
    fn tell(&mut self, name: String, value: String) -> Option<Reply> {
        if let Some((_, was)) = self.told.iter_mut().find(|(n, _)| *n == name) {
            if *was == value {
                return None;
            }
            was.clone_from(&value);
        } else {
            self.told.push((name.clone(), value.clone()));
        }
        Some(Reply::Status { name, value })
    }
}

#[cfg(test)]
mod tests {
    use turborel::db::Database;

    use super::*;

    /// The names and values of `replies`, each a Status.
    fn told(replies: &[Reply]) -> Vec<(String, String)> {
        replies
            .iter()
            .filter_map(|r| if let Reply::Status { name, value } = r { Some((name.clone(), value.clone())) } else { None })
            .collect()
    }

    /// Verifies: [DESIGN] RULES.md D190. A session's settings are all told
    /// as it begins, the session's own settings among them. After that only
    /// what a statement changed is told. That covers a setting set, then
    /// reset to the database's value, and the schema. A statement that
    /// changed nothing tells nothing.
    #[test]
    fn only_what_changed_is_told_again() {
        let db = Database::new();
        db.schema("CREATE SCHEMA AUTHORIZATION X").unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION Y").unwrap();
        let session = db.session("X");
        let mut status = Status::default();
        let begun = told(&status.begun(&session));
        assert!(begun.contains(&(AUTHORIZATION.into(), "X".into())) && begun.contains(&(READ_ONLY.into(), NO.into())));
        let zone = begun.iter().find(|(n, _)| n == "SESSION.TIME_ZONE").cloned().expect("a session's own setting");
        assert_eq!(told(&status.changed(&session)).len(), 0, "nothing changed");
        session.direct("SET TIME ZONE INTERVAL '+05:00' HOUR TO MINUTE").unwrap();
        assert_eq!(told(&status.changed(&session)), [("SESSION.TIME_ZONE".to_owned(), "+05:00".to_owned())]);
        session.direct("SET TIME ZONE LOCAL").unwrap();
        assert_eq!(told(&status.changed(&session)), [zone], "back to the database's");
        session.direct("SET SCHEMA 'Y'").unwrap();
        assert_eq!(told(&status.changed(&session)), [(SCHEMA.to_owned(), "Y".to_owned())]);
    }

    /// The value of CATALOG `status` tells as `session` begins.
    fn catalog(status: &mut Status, session: &Session) -> String {
        told(&status.begun(session)).into_iter().find(|(n, _)| n == CATALOG).map(|(_, v)| v).unwrap()
    }

    /// Verifies: [DESIGN] RULES.md D190, D397. CATALOG is told as the
    /// setting CATALOG.NAME, which is never null nor empty. It is TURBOREL
    /// by default. A null, as its value or its default, is refused, and so
    /// is a name of spaces alone. A name set is told, and a reset gives
    /// TURBOREL again.
    #[test]
    fn the_catalog_is_never_null() {
        let db = Database::new();
        db.schema("CREATE SCHEMA AUTHORIZATION X").unwrap();
        let mut status = Status::default();
        assert_eq!(catalog(&mut status, &db.session("X")), "TURBOREL");
        assert_eq!(db.set_setting(CATALOG_NAME, &Value::Null).unwrap_err().sqlcode(), -910_i32);
        assert_eq!(db.set_setting_default(CATALOG_NAME, &Value::Null).unwrap_err().sqlcode(), -910_i32);
        assert!(db.set_setting(CATALOG_NAME, &Value::Char("  ".into())).is_err(), "nor empty");
        db.set_setting(CATALOG_NAME, &Value::Char("SALES".into())).unwrap();
        assert_eq!(catalog(&mut status, &db.session("X")), "SALES");
        db.reset_setting(CATALOG_NAME).unwrap();
        assert_eq!(catalog(&mut status, &db.session("X")), "TURBOREL");
    }
}
