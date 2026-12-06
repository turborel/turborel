//! \[EXTENSION\] SERVER.DATABASES, the databases a server serves beside its
//! default, each by its name and directory (RULES.md D1551). It is a
//! setting of the default's, kept with it, set by `--set`, a configuration
//! file or SET DATABASE as any setting is. Its value is a list, by commas,
//! of `NAME=DIRECTORY`, so a directory holds no comma. A name is an
//! `<identifier>`, a regular one folded to upper case, and is given once.
//! A change opens the databases it adds, closes those it takes out, and
//! closes and opens again one whose directory it changes. One it keeps is
//! left as it is, open, closed or failed.

use std::collections::BTreeMap;

use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::error::{Code, Result, SqlError};
use turborel::settings::{Definition, Effect, Kind, SeenBy};
use turborel::value::Value;

use super::{Databases, Entry, State};

/// \[EXTENSION\] The databases the server serves beside its default, as
/// `NAME=DIRECTORY` by commas.
pub const DATABASES: &str = "SERVER.DATABASES";
/// \[DESIGN\] (RULES.md D3941) The longest value of `DATABASES`. It is a
/// bound of memory, as any setting's text has one, and no tuning value.
/// It holds 56 databases of the longest name and directory the DATABASES
/// table shows, 128 and 1024 characters, with their `=` and `,`, and some
/// thousand of names and paths of a few tens of characters.
const MOST_BYTES: usize = 64 * 1024;
/// What parts a database's name from its directory in `DATABASES`.
const NAMED: char = '=';
/// What parts the databases in `DATABASES`.
const APART: char = ',';

/// \[EXTENSION\] Declares SERVER.DATABASES on `db`, the default of a
/// server, unless it is declared already. A database served beside the
/// default has none, so it names no other.
///
/// # Errors
///
/// `Database::declare_setting`'s.
pub fn declare(db: &Database) -> Result<()> {
    if db.setting(DATABASES).is_ok() {
        return Ok(());
    }
    db.declare_setting(Definition {
        name: DATABASES.into(),
        kind: Kind::Text { max: MOST_BYTES },
        default: Value::Char(String::new().into()),
        per_session: false,
        node: false,
        effect: Effect::Statement,
        doc: "The databases the server serves beside this one, as NAME=DIRECTORY by commas; a change opens those added and closes those taken out.".into(),
        seen_by: SeenBy::Owner,
    })
}

/// `name` as an `<identifier>` names a database, a regular one in upper
/// case.
///
/// # Errors
///
/// SQLCODE -102 if it is not one identifier.
pub(crate) fn folded(name: &str) -> Result<String> {
    turborel::lexer::authorization_identifier(name.trim())
        .map_err(|e| SqlError::new(Code::Syntax, format!("[EXTENSION] {name} is not a database's name, an <identifier>: {}", e.msg)))
}

/// The databases `text` lists, each name with its directory.
///
/// # Errors
///
/// SQLCODE -102 if an item is not `NAME=DIRECTORY`, a name is no
/// identifier, a directory is empty, or a name is given twice.
pub(super) fn parse(text: &str) -> Result<BTreeMap<String, String>> {
    let mut listed = BTreeMap::new();
    for item in text.split(APART).map(str::trim).filter(|item| !item.is_empty()) {
        let wrong = || SqlError::new(Code::Syntax, format!("[EXTENSION] {DATABASES} lists {item}, not NAME=DIRECTORY"));
        let (name, directory) = item.split_once(NAMED).ok_or_else(wrong)?;
        let directory = directory.trim();
        if directory.is_empty() {
            return Err(wrong());
        }
        let name = folded(name)?;
        if listed.insert(name.clone(), directory.to_owned()).is_some() {
            return Err(SqlError::new(Code::Syntax, format!("[EXTENSION] {DATABASES} lists {name} twice")));
        }
    }
    Ok(listed)
}

/// What a change of the list asks of the databases.
#[derive(Default)]
struct Changes {
    /// Those to close, and whether each is taken out of the list after.
    close: Vec<(String, bool)>,
    /// Those to open, once those are closed.
    open: Vec<String>,
}

impl Databases {
    /// Opens and closes the databases as `text`, SERVER.DATABASES, now says.
    /// A value that cannot be read changes nothing, and is told.
    pub(super) fn reconcile(&self, text: &str) {
        let listed = match parse(text) {
            Ok(listed) => listed,
            Err(e) => return self.0.home.tell(&Event::Failed(e)),
        };
        let changes = self.planned(&listed);
        for (name, taken_out) in changes.close {
            // A failure to close is told and shown, as `closed` settles it.
            let _ = self.close(&name);
            if taken_out {
                self.entries().remove(&name);
            }
        }
        for name in changes.open {
            // A failure to open is told and shown, as `open` settles it.
            let _ = self.open(&name);
        }
    }

    /// What `listed` asks: the entries it adds made, closed, and the
    /// directories it changes written, each to be opened after.
    fn planned(&self, listed: &BTreeMap<String, String>) -> Changes {
        let mut changes = Changes::default();
        let mut entries = self.entries();
        for (name, entry) in entries.iter_mut() {
            let Some(directory) = &entry.directory else { continue };
            let Some(now) = listed.get(name) else {
                changes.close.push((name.clone(), true));
                continue;
            };
            if now != directory {
                changes.close.push((name.clone(), false));
                changes.open.push(name.clone());
                entry.directory = Some(now.clone());
            }
        }
        for (name, directory) in listed {
            if !entries.contains_key(name) {
                entries.insert(name.clone(), Entry { directory: Some(directory.clone()), state: State::Closed });
                changes.open.push(name.clone());
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D1551. SERVER.DATABASES lists
    /// NAME=DIRECTORY by commas, blanks around each part and empty items
    /// passed over, a regular name folded to upper case and a delimited one
    /// kept; an item with no `=`, an empty directory, a name that is no
    /// identifier or one given twice is refused (SQLCODE -102).
    #[test]
    fn the_list_is_names_and_directories() {
        let listed = parse(" sales = /srv/sales ,, \"Hr\"=/srv/hr,").unwrap();
        assert_eq!(
            listed.into_iter().collect::<Vec<_>>(),
            [("Hr".to_owned(), "/srv/hr".to_owned()), ("SALES".to_owned(), "/srv/sales".to_owned())]
        );
        assert!(parse("").unwrap().is_empty());
        for wrong in ["sales", "sales=", "sales= ", "1x=/d", "select=/d", "a=/x,A=/y"] {
            assert_eq!(parse(wrong).map_err(|e| e.sqlcode()), Err(-102_i32), "{wrong}");
        }
    }
}
