//! \[DESIGN\] `turboreld --dir PATH user ...` (RULES.md D43). Users are
//! managed on the database's directory while no server holds it, as an operator
//! sets a database up, its first user and owner among them. A running
//! server's owner manages users in SQL instead.
//!
//! A password is typed without its echo at a terminal, or else read from
//! standard input (`main.rs`), or from the file `--password-file` names
//! (`password_file.rs`, RULES.md D1449). It is never taken from the
//! command line, where other users of the machine could read it in the
//! list of processes.
//!
//! `--owner NAME` makes a database's first user, and so its owner, as the
//! server starts, the password read the same way. It does so of a
//! database kept nowhere, `--memory`, which has no directory to set up
//! before it is served, and of one the run creates in its directory, as a
//! container starts over an empty volume (D1449). A database that has an
//! owner keeps it, told as `owner_kept`, so a server restarted with the
//! same command line starts as before.

use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::Handle;

use turborel::catalog::{predefined, predefined_names};
use turborel::db::{Database, SignIn, UserLimits};
use turborel::diagnostics::Event;
use turborel::error::{Code, SqlError};
use turborel::lexer::authorization_identifier;
use turborel::system::MONITOR;
use turborel_server::password::Pbkdf2;
use turborel_server::replication::Replication;

use crate::{Config, Store, member, password_file, within};

/// \[DESIGN\] The owner `--owner` makes of a database that has none as the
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

/// Reads the owner's password of `config`, if it names one, from the file
/// `--password-file` names, if it names one, or else from the first line
/// of `input`.
///
/// # Errors
///
/// What is wrong, for the operator, if the password cannot be read or is
/// empty, or its file is one others may read (`password_file::read`).
pub fn read_owner_password(config: &mut Config, input: &mut dyn BufRead) -> Result<(), String> {
    if let Some(owner) = &mut config.owner {
        owner.password = Some(password(config.password_file.as_deref(), input)?);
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

/// \[EXTENSION\] What tells whether a node writes its database's log, a
/// replica serving as primary or a standby that took its range, looked at
/// once a tick (RULES.md D57, D4070).
pub(crate) struct Writing {
    /// True once the node writes, false once it never will, none while it
    /// may come to.
    pub(crate) writes: Box<dyn Fn() -> Option<bool> + Send>,
    /// How long it waits between looks.
    pub(crate) tick: Duration,
}

impl Writing {
    /// A replica's, `node`. It writes once its driver serves as primary,
    /// which it begins only at a turn, and a turn comes each tick (RULES.md
    /// D3923). It never will once its driver failed.
    pub(crate) fn of_replica(node: &Replication) -> Writing {
        let driver = Arc::clone(node.driver());
        let writes = move || {
            if driver.serving().is_some() {
                Some(true)
            } else if driver.failed().is_some() {
                Some(false)
            } else {
                None
            }
        };
        Writing { writes: Box::new(writes), tick: node.tick() }
    }
}

/// \[EXTENSION\] Does `work` on the database once its node writes its log,
/// as `writing` tells, on `runtime` (RULES.md D57, D4070). It looks once a
/// tick until the node does, or never will. This is for what a node
/// starting cannot do itself, as it is logged and only the writer logs.
/// That is the settings given as it starts, and the owner `--owner` names.
/// \[DESIGN\] Work that failed as the node stopped writing, its service
/// ended by a view change, is done again once the node writes again, until
/// it is done (RULES.md D4281). Each part of it is the same done twice. A
/// failure while the node still writes is the work's own, told as an
/// event named `what`, and not tried again.
pub(crate) fn once_serving(
    db: &Database,
    writing: Writing,
    runtime: &Handle,
    (what, work): (&'static str, impl Fn(&Database) -> Result<(), String> + Send + 'static),
) {
    let db = db.clone();
    runtime.spawn(async move {
        let mut work = work;
        loop {
            let writes = loop {
                match (writing.writes)() {
                    Some(writes) => break writes,
                    None => tokio::time::sleep(writing.tick).await,
                }
            };
            if !writes {
                return;
            }
            let on = db.clone();
            let Ok((back, done)) = tokio::task::spawn_blocking(move || {
                let done = work(&on);
                (work, done)
            })
            .await
            else {
                return;
            };
            work = back;
            match done {
                Ok(()) => return,
                Err(_) if (writing.writes)() != Some(true) => {}
                Err(why) => {
                    db.tell(&Event::Failed(SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D57: {what}: {why}"))));
                    return;
                }
            }
        }
    });
}

/// \[DESIGN\] Makes `owner` the database's first user and owner, unless
/// it has one already. That one was made before, by a run of the server or
/// a user command on its directory, or on another node and replicated
/// (RULES.md D57, D1449). A database has an owner once it has a user
/// (D43), so one with none has no user for `owner` to clash with. One that
/// has an owner keeps it, and that `owner` changed nothing is told as
/// `owner_kept`.
///
/// # Errors
///
/// As `make_owner`'s.
pub(crate) fn make_owner_unless_owned(db: &Database, owner: &Owner) -> Result<(), String> {
    match db.owner() {
        Ok(Some(kept)) => {
            db.tell(&Event::OwnerKept { name: owner.name.clone(), owner: kept });
            Ok(())
        }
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
    /// \[EXTENSION\] `add NAME --certificate`, a user that signs in by
    /// certificate alone, as CREATE USER NAME CERTIFICATE makes one, no
    /// password read (RULES.md D3514).
    Certificate {
        /// The user, as written.
        name: String,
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
    /// \[DESIGN\] `recover`, the owner's new password, read, its old one
    /// lost. On a member of a replica group it is staged for the group's
    /// primary to log (`member.rs`, RULES.md D2910).
    Recover,
    /// \[DESIGN\] `grant NAME ROLE`, a role of every database granted the
    /// user as the owner grants it, MONITOR, BACKUP, USER_ADMIN,
    /// REPLICATION_ADMIN or OPERATOR (RULES.md D2484, D3000, D3515). `add
    /// NAME --monitor` is this with MONITOR, the user added first, its
    /// password read.
    Grant {
        /// The user, as written.
        name: String,
        /// The role, as written.
        role: String,
        /// Whether the user is added first.
        added: bool,
    },
    /// \[EXTENSION\] `protect NAME`, the user protected from every holder
    /// of USER_ADMIN, as ALTER USER NAME PROTECTED protects it (RULES.md
    /// D3062, D3516).
    Protect {
        /// The user, as written.
        name: String,
    },
}

impl UserCommand {
    /// Whether it reads a password: `add` and `password` do.
    pub fn takes_password(&self) -> bool {
        match self {
            UserCommand::Add { .. } | UserCommand::Password { .. } | UserCommand::Recover => true,
            UserCommand::Grant { added, .. } => *added,
            UserCommand::Certificate { .. }
            | UserCommand::Drop { .. }
            | UserCommand::Owner { .. }
            | UserCommand::List
            | UserCommand::Protect { .. } => false,
        }
    }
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
        ["add", name, "--monitor"] => Ok(UserCommand::Grant { name: named(name), role: MONITOR.to_owned(), added: true }),
        ["add", name, "--certificate"] => Ok(UserCommand::Certificate { name: named(name) }),
        ["protect", name] => Ok(UserCommand::Protect { name: named(name) }),
        ["grant", name, role] => Ok(UserCommand::Grant { name: named(name), role: named(role), added: false }),
        ["password", name] => Ok(UserCommand::Password { name: named(name) }),
        ["drop", name] => Ok(UserCommand::Drop { name: named(name) }),
        ["owner", name] => Ok(UserCommand::Owner { name: named(name) }),
        ["list"] => Ok(UserCommand::List),
        ["recover"] => Ok(UserCommand::Recover),
        _ => Err(format!(
            "user takes add NAME [--owner | --monitor | --certificate], password NAME, drop NAME, owner NAME, grant NAME ROLE, protect NAME, list or recover, not {}",
            words.join(" ")
        )),
    }
}

/// A password: the one the file at `file` holds, if one is named, else
/// the first line of `input`.
fn password(file: Option<&Path>, input: &mut dyn BufRead) -> Result<String, String> {
    file.map_or_else(|| typed(input), password_file::read)
}

/// A password, the first line of `input`, its line end dropped.
fn typed(input: &mut dyn BufRead) -> Result<String, String> {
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

/// Does `command` to `db`, a password read by `read`, and writes what it
/// did to `out`.
fn act(
    db: &Database,
    command: &UserCommand,
    (read, out): (&mut dyn FnMut() -> Result<String, String>, &mut dyn Write),
) -> Result<(), String> {
    let failed = |e: SqlError| e.to_string();
    let said = match command {
        UserCommand::Add { name, owner } => {
            let name = user(name)?;
            add(db, &name, &read()?, *owner)?;
            format!("user {name} added{}", if *owner { ", the owner" } else { "" })
        }
        UserCommand::Certificate { name } => certified(db, &user(name)?)?,
        UserCommand::Protect { name } => protected(db, &user(name)?)?,
        UserCommand::Password { name } => {
            let name = user(name)?;
            let verifier = Pbkdf2::of(db).make(&read()?).map_err(failed)?;
            db.set_verifier(&name, verifier.as_bytes()).map_err(failed)?;
            format!("user {name} has a new password")
        }
        UserCommand::Recover => recovered(db, &read()?)?,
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
        UserCommand::Grant { name, role, added } => {
            let name = user(name)?;
            if *added {
                add(db, &name, &read()?, false)?;
            }
            let role = granted(db, &name, role)?;
            format!("user {name}{} granted {role}", if *added { " added and" } else { "" })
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

/// \[EXTENSION\] Makes `name`, an authorization identifier read, a user of
/// `db` that signs in by certificate alone, as the host program's API and
/// CREATE USER NAME CERTIFICATE make one, and says so (RULES.md D2734,
/// D3514). It keeps no verifier, so no password is read. The first user of
/// a database with no owner owns it, as `user add` makes one.
fn certified(db: &Database, name: &str) -> Result<String, String> {
    db.create_user_signing_in(name, (&[], SignIn::Certificate), UserLimits::default()).map_err(|e| e.to_string())?;
    Ok(format!("user {name} added, signing in by certificate"))
}

/// \[EXTENSION\] Protects `name`, an authorization identifier read, from
/// every holder of USER_ADMIN, as the owner's ALTER USER NAME PROTECTED
/// does, through the host program's API, and says so (RULES.md D3062,
/// D3516). A user protected already stays so.
fn protected(db: &Database, name: &str) -> Result<String, String> {
    db.set_protected(name, true).map_err(|e| e.to_string())?;
    Ok(format!("user {name} protected"))
}

/// \[DESIGN\] Gives the owner of `db`, a database of no replica group,
/// the password `typed`, whatever its old one was, as `user password`
/// would given the owner's name, and says so (RULES.md D2910).
fn recovered(db: &Database, typed: &str) -> Result<String, String> {
    let failed = |e: SqlError| e.to_string();
    let owner =
        db.owner().map_err(failed)?.ok_or_else(|| "the database has no owner to recover: add one with user add NAME --owner".to_owned())?;
    let verifier = Pbkdf2::of(db).make(typed).map_err(failed)?;
    db.set_verifier(&owner, verifier.as_bytes()).map_err(failed)?;
    Ok(format!("user {owner}, the owner, has a new password"))
}

/// \[DESIGN\] Grants `role`, as written, a role of every database, to
/// `name`, an authorization identifier read, as the owner of `db` grants
/// it in SQL. The roles are MONITOR, BACKUP, USER_ADMIN, REPLICATION_ADMIN
/// and OPERATOR, so the right is the one the owner gives (RULES.md D520,
/// D2481, D2484, D3000, D3515). Gives the role's name.
///
/// # Errors
///
/// What failed, for the operator. The role may be neither, the database
/// may have no owner, or the grant may be refused.
fn granted(db: &Database, name: &str, role: &str) -> Result<String, String> {
    let role = user(role)?;
    if !predefined(&role) {
        return Err(format!(
            "user grant takes a role of every database, {}, not {role}",
            predefined_names().collect::<Vec<_>>().join(", ")
        ));
    }
    let failed = |e: SqlError| e.to_string();
    let owner = db
        .owner()
        .map_err(failed)?
        .ok_or_else(|| "the database has no owner to grant the role: add one with user add NAME --owner".to_owned())?;
    let session = db.session(&owner);
    // The user named as a delimited identifier, as it is kept.
    session.run(&format!("GRANT {role} TO \"{}\"", name.replace('"', "\"\""))).map_err(failed)?;
    session.commit().map_err(failed)?;
    Ok(role)
}

/// Does `command` to the database `config` names, kept in a directory, a
/// password read from the file `--password-file` names, or else from
/// `input`, and writes what it did to `out`. The database is closed after.
///
/// # Errors
///
/// What failed, for the operator. The database may not be kept in a
/// directory, or be held by a server. A user may not be there, or be there
/// already. A name may not be an authorization identifier, or a password
/// not given, or its file one others may read (`password_file::read`).
pub fn run_user(config: &Config, command: &UserCommand, (input, out): (&mut dyn BufRead, &mut dyn Write)) -> Result<(), String> {
    if config.store == Store::Memory {
        return Err("user works on a database kept in a directory: name it with --dir".into());
    }
    let mut read = || password(config.password_file.as_deref(), input);
    if *command == UserCommand::Recover && member::staged_recovery(config, &mut read, out)? {
        return Ok(());
    }
    within(config, None, |server| act(server.database(), command, (&mut read, out)))
}

#[cfg(test)]
mod tests;
