//! \[DESIGN\] `turboreld --dir PATH user ...` (RULES.md D43). Users are
//! managed on the database's directory while no server holds it, as an operator
//! sets a database up, its first user and owner among them. A running
//! server's owner manages users in SQL instead.
//!
//! A password is typed without its echo at a terminal, or else read from
//! standard input (`main.rs`). It is never taken from the command line,
//! where other users of the machine could read it in the list of processes.
//!
//! A database kept nowhere, `--memory`, has no directory to set up
//! before it is served. `--owner NAME` makes its first user, and so its
//! owner, as the server starts, the password read the same way. Without
//! it, such a database has no owner, so no one could manage its users or
//! set its settings in SQL.

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::Runtime;

use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::error::{Code, SqlError};
use turborel::lexer::authorization_identifier;
use turborel_server::password::Pbkdf2;
use turborel_server::replication::Replication;

use crate::{Config, Store, within};

/// \[DESIGN\] The owner `--owner` makes of a database kept nowhere as the
/// server starts. It holds its name, as written, and its password, once
/// read.
#[derive(Clone, PartialEq, Eq)]
pub struct Owner {
    /// The user, as written.
    pub name: String,
    /// Its password, read before the server starts (`read_owner_password`).
    pub password: Option<String>,
}

impl std::fmt::Debug for Owner {
    /// Never the password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Owner({})", self.name)
    }
}

/// Reads the owner's password of `config`, if it names one, from the first
/// line of `input`.
///
/// # Errors
///
/// What is wrong, for the operator, if the password cannot be read or is
/// empty.
pub fn read_owner_password(config: &mut Config, input: &mut dyn BufRead) -> Result<(), String> {
    if let Some(owner) = &mut config.owner {
        owner.password = Some(password(input)?);
    }
    Ok(())
}

/// Makes `owner` a user of `db`, of its password, and the database's
/// owner.
///
/// # Errors
///
/// What failed, for the operator. The password may not have been read, the
/// name may not be an authorization identifier, or a verifier may not be
/// made.
pub(crate) fn make_owner(db: &Database, owner: &Owner) -> Result<(), String> {
    let typed = owner.password.as_deref().ok_or_else(|| "--owner: the owner's password is read before the server starts".to_owned())?;
    let name = user(&owner.name)?;
    add(db, &name, typed, true)
}

/// Makes `name`, an authorization identifier already read, a user of `db`
/// of the password `typed`, and the database's owner if `owner`. The first
/// user of a database with no owner owns it as it is created, which told
/// its owner_changed event, so it is not made the owner again: that would
/// log the change and tell the event twice.
fn add(db: &Database, name: &str, typed: &str, owner: bool) -> Result<(), String> {
    let failed = |e: SqlError| e.to_string();
    let verifier = Pbkdf2::of(db).make(typed).map_err(failed)?;
    db.create_user(name, verifier.as_bytes()).map_err(failed)?;
    if owner && db.owner().map_err(failed)?.as_deref() != Some(name) {
        db.set_owner(name).map_err(failed)?;
    }
    Ok(())
}

/// \[DESIGN\] How often `once_serving` looks whether its replica serves.
/// A view change takes many ticks, so a look each tenth of a second adds
/// little to the wait, and each look is cheap.
const SERVING_POLL: Duration = Duration::from_millis(100);

/// \[EXTENSION\] Does `work` on the database once `node`, its replica,
/// serves as primary (RULES.md D57), on `runtime`. It looks every
/// `SERVING_POLL` until it does, or the replica fails. A failure of the work
/// is told as an event, named `what`. This is for what a node starting
/// cannot do itself, as it is logged and the group commits it. That is the
/// settings given as it starts, and the owner `--owner` names.
pub(crate) fn once_serving(
    db: &Database,
    node: &Replication,
    runtime: &Runtime,
    (what, work): (&'static str, impl FnOnce(&Database) -> Result<(), String> + Send + 'static),
) {
    let (db, driver) = (db.clone(), Arc::clone(node.driver()));
    runtime.spawn(async move {
        while driver.serving().is_none() && driver.failed().is_none() {
            tokio::time::sleep(SERVING_POLL).await;
        }
        if driver.serving().is_none() {
            return;
        }
        let telling = db.clone();
        let done = tokio::task::spawn_blocking(move || work(&db)).await;
        if let Ok(Err(why)) = done {
            telling.tell(&Event::Failed(SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D57: {what}: {why}"))));
        }
    });
}

/// \[EXTENSION\] Makes `owner` the database's first user and owner, unless
/// it has one already, made on another node and replicated (RULES.md
/// D57).
///
/// # Errors
///
/// As `make_owner`'s.
pub(crate) fn make_owner_unless_owned(db: &Database, owner: &Owner) -> Result<(), String> {
    match db.owner() {
        Ok(Some(_)) => Ok(()),
        Ok(None) => make_owner(db, owner),
        Err(e) => Err(e.to_string()),
    }
}

/// What a user command does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserCommand {
    /// `add NAME [--owner]`, a user, its password read, made the owner if
    /// asked.
    Add {
        /// The user, as written.
        name: String,
        /// Whether it owns the database.
        owner: bool,
    },
    /// `password NAME`, a user's new password, read.
    Password {
        /// The user, as written.
        name: String,
    },
    /// `drop NAME`.
    Drop {
        /// The user, as written.
        name: String,
    },
    /// `owner NAME`, the user made the database's owner.
    Owner {
        /// The user, as written.
        name: String,
    },
    /// `list`, every user, the owner marked.
    List,
}

/// The user command `words`, after `user`.
///
/// # Errors
///
/// What is wrong with it, for the operator.
pub fn parse_user(words: &[String]) -> Result<UserCommand, String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let named = |name: &str| name.to_owned();
    match words.as_slice() {
        ["add", name] => Ok(UserCommand::Add { name: named(name), owner: false }),
        ["add", name, "--owner"] => Ok(UserCommand::Add { name: named(name), owner: true }),
        ["password", name] => Ok(UserCommand::Password { name: named(name) }),
        ["drop", name] => Ok(UserCommand::Drop { name: named(name) }),
        ["owner", name] => Ok(UserCommand::Owner { name: named(name) }),
        ["list"] => Ok(UserCommand::List),
        _ => Err(format!("user takes add NAME [--owner], password NAME, drop NAME, owner NAME or list, not {}", words.join(" "))),
    }
}

/// A password, the first line of `input`, its line end dropped.
fn password(input: &mut dyn BufRead) -> Result<String, String> {
    let mut line = String::new();
    input.read_line(&mut line).map_err(|e| format!("cannot read a password: {e}"))?;
    let password = line.strip_suffix('\n').unwrap_or(&line);
    let password = password.strip_suffix('\r').unwrap_or(password);
    if password.is_empty() {
        return Err("a password is not empty: give it on standard input".into());
    }
    Ok(password.to_owned())
}

/// `name`, an `<authorization identifier>`, as the database keeps it.
fn user(name: &str) -> Result<String, String> {
    authorization_identifier(name).map_err(|e| e.msg)
}

/// Does `command` to `db`, a password read from `input`, and writes what
/// it did to `out`.
fn act(db: &Database, command: &UserCommand, (input, out): (&mut dyn BufRead, &mut dyn Write)) -> Result<(), String> {
    let failed = |e: SqlError| e.to_string();
    let said = match command {
        UserCommand::Add { name, owner } => {
            let name = user(name)?;
            add(db, &name, &password(input)?, *owner)?;
            format!("user {name} added{}", if *owner { ", the owner" } else { "" })
        }
        UserCommand::Password { name } => {
            let name = user(name)?;
            let verifier = Pbkdf2::of(db).make(&password(input)?).map_err(failed)?;
            db.set_verifier(&name, verifier.as_bytes()).map_err(failed)?;
            format!("user {name} has a new password")
        }
        UserCommand::Drop { name } => {
            let name = user(name)?;
            db.drop_user(&name).map_err(failed)?;
            format!("user {name} dropped")
        }
        UserCommand::Owner { name } => {
            let name = user(name)?;
            db.set_owner(&name).map_err(failed)?;
            format!("user {name} owns the database")
        }
        UserCommand::List => {
            let owner = db.owner().map_err(failed)?;
            let users = db.users().map_err(failed)?;
            users.iter().map(|u| if owner.as_ref() == Some(u) { format!("{u} (owner)") } else { u.clone() }).collect::<Vec<_>>().join("\n")
        }
    };
    if !said.is_empty() {
        writeln!(out, "{said}").map_err(|e| format!("cannot write: {e}"))?;
    }
    Ok(())
}

/// Does `command` to the database `config` names, kept in a directory, a
/// password read from `input`, and writes what it did to `out`. The
/// database is closed after.
///
/// # Errors
///
/// What failed, for the operator. The database may not be kept in a
/// directory, or be held by a server. A user may not be there, or be there
/// already. A name may not be an authorization identifier, or a password
/// not given.
pub fn run_user(config: &Config, command: &UserCommand, (input, out): (&mut dyn BufRead, &mut dyn Write)) -> Result<(), String> {
    if config.store == Store::Memory {
        return Err("user works on a database kept in a directory: name it with --dir".into());
    }
    within(config, None, |server| act(server.database(), command, (input, out)))
}
