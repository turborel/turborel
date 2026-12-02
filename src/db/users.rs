//! \[EXTENSION\] Users and the database's owner (RULES.md D43). Which
//! `<identifier>`s are valid `<authorization identifier>`s is
//! implementation-defined [ISO/IEC 9075:1992 §5.4; Annex B, item 41]. Here
//! any is, for a session the host program starts. A user is one a server's
//! clients may prove they are, by a verifier the database keeps.
//!
//! A verifier is opaque to the database. A `Credentials` plug-in makes it
//! of a password, and the authenticator that made it checks a password
//! against it. Users and the owner are definitions, logged and kept with
//! the others, made outside any transaction. The owner, a user, is the one
//! who manages the users in SQL (RULES.md D43). The host program's Rust API
//! manages them unrestricted. Who may create roles is implementation-defined
//! [ISO/IEC 9075-2:2023 §12.4, IW141]. Here it is the owner and each user it
//! allows (`creators`). A user's limits on what its sessions hold are kept
//! with it (`users/limits.rs`, RULES.md D1485), and so are how it signs
//! in (`users/sign_in.rs`, RULES.md D2730) and the role its sessions start
//! with (`users/default_role.rs`, RULES.md D2601).

mod default_role;
mod limits;
mod sign_in;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, PoisonError};

use super::{Completion, Database, Session, State, api};
use crate::ast::UserStatement;
use crate::diagnostics::{Event, Extension};
use crate::error::{At, Code, Result, SqlError, fail};
use crate::lexer::MAX_IDENTIFIER_LENGTH;
use crate::log::record::{Change, Record};

pub(crate) use default_role::{default_role_change, default_roles, put_default_role, put_default_roles};
pub use limits::UserLimits;
pub(crate) use limits::{Gauges, Kept, limits as user_limits, put_limits};
pub use sign_in::SignIn;
pub(crate) use sign_in::{put_sign_in, put_sign_ins, sign_in_change, sign_ins};

/// \[EXTENSION\] What makes a user's verifier of a password, an extension
/// point (RULES.md D43).
///
/// Its contract (RULES.md R-SAFE-3) is this. `verifier` returns bytes from
/// which no one can find the password sooner than by guessing it, made slow
/// to guess (D26). The authenticator of the same scheme checks a password
/// against them. It may take long, and never calls back into the database
/// (R-ERR-4).
pub trait Credentials: Send + Sync {
    /// Its name, for diagnostics.
    fn name(&self) -> &'static str;
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. By default it has
    /// none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// The verifier of `password`, for the user `user`.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot make one, as when the system gives it no
    /// randomness.
    fn verifier(&self, user: &str, password: &str) -> Result<Vec<u8>>;
}

/// The users, their verifiers, and the owner. They are part of the
/// definitions, and copied with them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Users {
    owner: Option<String>,
    verifiers: Arc<BTreeMap<String, Vec<u8>>>,
    /// The users the owner allows to create roles.
    creators: Arc<BTreeSet<String>>,
    /// \[EXTENSION\] The limits of each user that has any (RULES.md D1485).
    limits: Arc<BTreeMap<String, UserLimits>>,
    /// \[EXTENSION\] How each user whose way is kept signs in (RULES.md
    /// D2730).
    sign_ins: Arc<BTreeMap<String, SignIn>>,
    /// \[EXTENSION\] The default role of each user that has one (RULES.md
    /// D2601).
    default_roles: Arc<BTreeMap<String, String>>,
}

impl Users {
    /// The owner, if the database has one.
    pub(crate) fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// Whether `name` is a user.
    pub(crate) fn exists(&self, name: &str) -> bool {
        self.verifiers.contains_key(name)
    }

    /// Every user and its verifier, in order of name.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&String, &Vec<u8>)> {
        self.verifiers.iter()
    }

    /// Sets `name`'s verifier, or with none drops `name`, its limits, how
    /// it signs in and its default role, as a log record says. The record
    /// was checked when it was made.
    pub(crate) fn replay_user(&mut self, name: &str, verifier: Option<Vec<u8>>) {
        let verifiers = Arc::make_mut(&mut self.verifiers);
        match verifier {
            Some(v) => verifiers.insert(name.to_owned(), v),
            None => verifiers.remove(name),
        };
        if !self.verifiers.contains_key(name) {
            self.replay_limits(name, UserLimits::default());
            self.replay_sign_in(name, None);
            self.replay_default_role(name, None);
        }
    }

    /// Sets the owner, as a log record says. The record was checked when it
    /// was made.
    pub(crate) fn replay_owner(&mut self, name: &str) {
        self.owner = Some(name.to_owned());
    }

    /// The users allowed to create roles, in order of name.
    pub(crate) fn creators(&self) -> impl Iterator<Item = &String> {
        self.creators.iter()
    }

    /// [ISO/IEC 9075-2:2023 §12.4, IW141] Whether `name` may create a role,
    /// as the owner or a user it allows.
    pub(crate) fn creates_roles(&self, name: &str) -> bool {
        self.owner.as_deref() == Some(name) || self.creators.contains(name)
    }

    /// Allows `name` to create roles, or no more, as a log record says. The
    /// record was checked when it was made.
    pub(crate) fn replay_creator(&mut self, name: &str, allowed: bool) {
        let creators = Arc::make_mut(&mut self.creators);
        if allowed {
            creators.insert(name.to_owned());
        } else {
            creators.remove(name);
        }
    }
}

/// A user statement's Syntax Rule broken (SQLCODE -103).
fn refused(message: &str) -> SqlError {
    SqlError::new(Code::SyntaxRule, format!("[EXTENSION] {message}"))
}

/// What is done to a user.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    Create,
    Change,
    Drop,
}

/// What a user created takes with it in the same change, its limits, how
/// it signs in and its default role.
type Properties<'a> = (UserLimits, Option<SignIn>, Option<&'a str>);

impl State {
    /// Does `act` to the user `name`, of `verifier`, and logs it.
    fn define_user(&mut self, name: &str, verifier: Option<&[u8]>, act: Act) -> Result<()> {
        let length = name.chars().count();
        if length == 0 || length > MAX_IDENTIFIER_LENGTH {
            return Err(refused(&format!("a user's name is from 1 to {MAX_IDENTIFIER_LENGTH} characters")));
        }
        let exists = self.users.exists(name);
        if act == Act::Create && exists {
            return Err(refused(&format!("a user {name} exists already")));
        }
        if act != Act::Create && !exists {
            return Err(refused(&format!("there is no user {name}")));
        }
        if act == Act::Drop && self.users.owner() == Some(name) {
            let why = format!("{name} owns the database, so the user is dropped only once the database has another owner");
            return Err(refused(&why));
        }
        // [ISO/IEC 9075-2:2023 §12.4 SR1] A role's name is no user's.
        if act == Act::Create && self.catalog.roles().is_role(name) {
            return Err(refused(&format!("{name} is a role's name, which no user takes")));
        }
        let kept = verifier.map(<[u8]>::to_vec);
        self.users.replay_user(name, kept.clone());
        self.log_definition(None, Change::User { name: name.to_owned(), verifier: kept })?;
        // A user dropped may create roles no more.
        if act == Act::Drop && self.users.creators.contains(name) {
            self.define_creator(name, false)?;
        }
        Ok(())
    }

    /// Allows the user `name` to create roles, or no more, as `allowed`
    /// says, and logs it.
    fn define_creator(&mut self, name: &str, allowed: bool) -> Result<()> {
        if !self.users.exists(name) {
            return Err(refused(&format!("there is no user {name}")));
        }
        self.users.replay_creator(name, allowed);
        self.log_definition(None, Change::RoleCreator { name: name.to_owned(), allowed })
    }

    /// Makes the user `name` the owner, and logs it.
    fn define_owner(&mut self, name: &str) -> Result<()> {
        if !self.users.exists(name) {
            return Err(refused(&format!("there is no user {name} to own the database")));
        }
        self.users.replay_owner(name);
        self.log_definition(None, Change::Owner { name: name.to_owned() })
    }
}

impl Database {
    /// Does `act` to the user `name`, and tells the diagnostics. The first
    /// user created, of a database with no owner, owns it, in the same
    /// change. So a database never has users and no owner. A user created
    /// takes `limits`, how it signs in, `sign_in`, and the default role
    /// `role` in the same change too, the role checked before anything is
    /// logged. A new verifier is refused a user that signs in by
    /// certificate alone (RULES.md D2736).
    fn user(&self, (name, verifier): (&str, Option<&[u8]>), act: Act, (limits, sign_in, role): Properties<'_>) -> Result<()> {
        let owns = self.change(|st| {
            if act == Act::Change {
                st.takes_password(name)?;
            }
            if let Some(role) = role {
                st.known_role(name, role)?;
            }
            st.define_user(name, verifier, act)?;
            if act == Act::Create && !limits.is_none() {
                st.define_limits(name, limits)?;
            }
            if let Some(way) = sign_in {
                st.define_sign_in(name, way)?;
            }
            if act == Act::Create && role.is_some() {
                st.define_default_role(name, role)?;
            }
            let first = act == Act::Create && st.users.owner().is_none();
            if first {
                st.define_owner(name)?;
            }
            Ok(first)
        })?;
        self.emit(&Event::UserChanged { name: name.to_owned(), dropped: act == Act::Drop });
        if owns {
            self.emit(&Event::OwnerChanged { name: name.to_owned() });
        }
        Ok(())
    }

    /// \[EXTENSION\] Creates the user `name`, an authorization identifier as
    /// written, with `verifier`, which a `Credentials` plug-in made. The
    /// first user of a database with no owner becomes its owner.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if `name` is empty, longer than an identifier may be,
    /// or a user already; any error of the log.
    pub fn create_user(&self, name: &str, verifier: &[u8]) -> Result<()> {
        self.user((name, Some(verifier)), Act::Create, (UserLimits::default(), None, None))
    }

    /// \[EXTENSION\] Creates the user `name` with `verifier`, as
    /// `create_user` does, and with `limits` in the same change (RULES.md
    /// D1485).
    ///
    /// # Errors
    ///
    /// As `create_user`'s.
    pub fn create_user_limited(&self, name: &str, verifier: &[u8], limits: UserLimits) -> Result<()> {
        self.user((name, Some(verifier)), Act::Create, (limits, None, None))
    }

    /// \[EXTENSION\] Gives the user `name` the verifier `verifier`.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user, or it signs in by certificate
    /// alone (RULES.md D2736); any error of the log.
    pub fn set_verifier(&self, name: &str, verifier: &[u8]) -> Result<()> {
        self.user((name, Some(verifier)), Act::Change, (UserLimits::default(), None, None))
    }

    /// \[EXTENSION\] Drops the user `name`. What its authorization
    /// identifier owns stays, because an identifier is a name, not a user.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user, or it owns the database; any
    /// error of the log.
    pub fn drop_user(&self, name: &str) -> Result<()> {
        self.user((name, None), Act::Drop, (UserLimits::default(), None, None))
    }

    /// \[EXTENSION\] Allows the user `name` to create roles, or no more, as
    /// `allowed` says [ISO/IEC 9075-2:2023 §12.4, IW141]. The owner always
    /// may.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user; any error of the log.
    pub fn allow_role_creator(&self, name: &str, allowed: bool) -> Result<()> {
        self.change(|st| st.define_creator(name, allowed))
    }

    /// \[EXTENSION\] The verifier of the user `name`, if there is one.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn verifier(&self, name: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.snapshot()?.users.entries().find(|(n, _)| *n == name).map(|(_, v)| v.clone()))
    }

    /// \[EXTENSION\] Whether `name` is a user, so a server ends the
    /// sessions of a user once it is dropped (RULES.md D43).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn is_user(&self, name: &str) -> Result<bool> {
        Ok(self.snapshot()?.users.exists(name))
    }

    /// Whether `name` is a role's [ISO/IEC 9075-2:2023 §4.42.3]. So a server
    /// signs in no session as one, since a session's SQL-session user
    /// identifier is a user's [§19.2 GR5].
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn is_role(&self, name: &str) -> Result<bool> {
        Ok(self.snapshot()?.catalog.roles().is_role(name))
    }

    /// \[EXTENSION\] Every user, in order of name.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn users(&self) -> Result<Vec<String>> {
        Ok(self.snapshot()?.users.entries().map(|(n, _)| n.clone()).collect())
    }

    /// \[EXTENSION\] Makes the user `name` the database's owner.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user; any error of the log.
    pub fn set_owner(&self, name: &str) -> Result<()> {
        self.change(|st| st.define_owner(name))?;
        self.emit(&Event::OwnerChanged { name: name.to_owned() });
        Ok(())
    }

    /// \[EXTENSION\] Reconfigures the group of replicas keeping this
    /// database to `members`, `number=host:port` by commas (RULES.md D57,
    /// ALTER DATABASE REPLICATION MEMBERS). The record of it is appended as
    /// the last of the group's epoch (`Log::reconfigure`) and synced, which
    /// waits for the group to commit it. The next epoch's primary then
    /// serves.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if `members` is malformed, with a number 0 or twice or
    /// an address not `host:port`; -910 if the database is kept by no group
    /// or does not serve as its primary; -917 while it takes no change;
    /// -919 if a session's call makes it and its database was or is being
    /// opened again since the call began (RULES.md D1413).
    pub fn reconfigure(&self, members: &str) -> Result<()> {
        let parsed = parse_members(members)?;
        let st = self.admitted_snapshot()?;
        let log = st.log.clone().ok_or_else(|| api("[DESIGN] RULES.md D57: a database with no log is kept by no group"))?;
        st.tx.taking_changes()?;
        let record = Record { tx: crate::txn::NO_TRANSACTION, change: Change::Reconfiguration { members: members.to_owned() } }.encode();
        let lsn = log.reconfigure(&record, &parsed)?;
        // Committed, the record ends the epoch and the database is deposed,
        // maybe before this sync begins (RULES.md D57).
        st.tx.sync_appended(&*log, lsn)?;
        self.emit(&Event::Reconfigured { members: members.to_owned() });
        Ok(())
    }

    /// \[EXTENSION\] Hands the primacy of the group of replicas keeping this
    /// database to `member`, by one view change (RULES.md D1490, ALTER
    /// DATABASE REPLICATION PRIMARY TO). It returns once this node, the
    /// primary, has given its view up for the member's. The node is then
    /// deposed and opened again in place, as any primary leaving its view.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 while it takes no change, as a backup; -910 if the
    /// database is kept by no group or does not serve as its primary;
    /// -910 (SQLSTATE TBR03) if `member` is no member, the primary already,
    /// or not caught up.
    pub fn hand_over(&self, member: u32) -> Result<()> {
        let st = self.snapshot()?;
        let log = st.log.clone().ok_or_else(|| api("[DESIGN] RULES.md D57: a database with no log is kept by no group"))?;
        st.tx.taking_changes()?;
        drop(st);
        log.hand_over(member)
    }

    /// \[EXTENSION\] The database's owner, if it has one.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn owner(&self) -> Result<Option<String>> {
        Ok(self.snapshot()?.users.owner().map(str::to_owned))
    }

    /// \[EXTENSION\] Sets what makes users' verifiers of the passwords SQL
    /// gives them (`CREATE USER ... PASSWORD`), in place of any set before.
    /// Its settings are declared and told it (`Configurable`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a setting it declares is refused (RULES.md D36), or
    /// the database is closed.
    pub fn set_credentials(&self, credentials: Box<dyn Credentials>) -> Result<()> {
        let credentials: Arc<dyn Credentials> = Arc::from(credentials);
        self.declare_plugin(credentials.name(), credentials.configurable())?;
        *self.credentials_slot().write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&credentials));
        self.emit(&Event::Registered { kind: Extension::Credentials, name: credentials.name().to_owned() });
        self.tell_plugin(credentials.configurable())
    }

    /// What makes verifiers, if it was set. \[EXTENSION\] An extension's,
    /// while one brings it, takes the place of the one set (RULES.md D222).
    pub(super) fn credentials(&self) -> Option<Arc<dyn Credentials>> {
        let theirs = self.snapshot().ok().and_then(|st| st.extension_credentials());
        theirs.or_else(|| self.credentials_slot().read().unwrap_or_else(PoisonError::into_inner).clone())
    }
}

impl Session {
    /// \[EXTENSION\] Checks that `what`, a statement only the database's
    /// owner runs (RULES.md D36, D43), may run. It runs outside a
    /// transaction, as a definition is made, and by the owner.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 in a transaction; -104 if the session's identifier is
    /// not the owner's, or the database has none.
    pub(super) fn as_owner(&self, what: &str) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            return fail(Code::TransactionState, format!("[EXTENSION] {what} runs outside a transaction: commit or roll back first"));
        }
        if self.db.owner()?.as_deref() != Some(self.auth().as_str()) {
            return fail(Code::Privilege, format!("[EXTENSION] only the database's owner runs {what}, and {} is not it", self.auth()));
        }
        Ok(())
    }

    /// \[EXTENSION\] Hands the database on to the user `name`, by its owner,
    /// so a running server's owner is changed from a client (RULES.md D43).
    /// It runs outside a transaction, as a definition is made. It is checked
    /// and made in one change of the definitions, so of two owners' sessions
    /// handing it on at once, the second is refused. It is logged and told
    /// as `Database::set_owner` does. A session of the former owner goes on,
    /// as the owner no more from its next statement.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 in a transaction; -104 if the session's identifier is
    /// not the owner's, or the database has none; -103 if there is no
    /// user `name`; any error of the log.
    pub fn set_owner(&self, name: &str) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            return fail(Code::TransactionState, "[EXTENSION] the database is handed on outside a transaction: commit or roll back first");
        }
        let me = self.auth().clone();
        self.db.change(|st| {
            if st.users.owner() != Some(me.as_str()) {
                return fail(Code::Privilege, format!("[EXTENSION] only the database's owner hands it on, and {me} is not it"));
            }
            st.define_owner(name)
        })?;
        self.db.emit(&Event::OwnerChanged { name: name.to_owned() });
        Ok(())
    }

    /// \[EXTENSION\] Runs the user statement `stmt`, ALTER DATABASE, or a
    /// statement of backups, by the database's owner only and outside a
    /// transaction.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 in a transaction; -104 if the session's identifier is
    /// not the owner's; -910 if no `Credentials` plug-in is set to make a
    /// verifier; those of `Database::create_user`, `set_verifier`,
    /// `drop_user`, `Session::set_owner`.
    pub(super) fn user_statement(&self, stmt: &UserStatement) -> Result<Completion> {
        if let Some(done) = self.backup_statement(stmt)? {
            return Ok(done);
        }
        self.as_owner(if matches!(stmt, UserStatement::Owner { .. } | UserStatement::Members { .. } | UserStatement::Primary { .. }) {
            "ALTER DATABASE"
        } else {
            "a user statement"
        })?;
        let verified = |name: &str, password: &str| {
            let credentials = self.db.credentials().ok_or_else(|| {
                SqlError::new(Code::Api, "[EXTENSION] no credentials plug-in is set to keep a password (Database::set_credentials)")
            })?;
            credentials.verifier(name, password)
        };
        match stmt {
            UserStatement::Create { name: (name, at), password, certificate, limits, role } => {
                let role = self.default_role_named(name, role.as_ref())?.role();
                let proof = password.as_ref().map(|p| verified(name, p)).transpose()?.unwrap_or_default();
                let way = sign_in::written((password.is_some(), *certificate));
                self.db.create_signing_in(name, (&proof, way), (UserLimits::default().with(limits), role)).or_at(*at)?;
            }
            UserStatement::SignIn { name: (name, at), by } => {
                let proof = by.password.as_ref().and_then(Option::as_ref).map(|p| verified(name, p)).transpose()?;
                let way = sign_in::written((by.password.is_some(), by.certificate));
                self.db.set_sign_in(name, way, proof.as_deref()).or_at(*at)?;
            }
            UserStatement::Properties { name: (name, at), limits, role } => {
                let role = self.default_role_named(name, role.as_ref())?;
                self.db.change_user_properties(name, limits, role).or_at(*at)?;
            }
            UserStatement::Alter { name: (name, at), password } => self.db.set_verifier(name, &verified(name, password)?).or_at(*at)?,
            UserStatement::RoleCreator { name: (name, at), allowed } => self.db.allow_role_creator(name, *allowed).or_at(*at)?,
            UserStatement::Drop { name: (name, at) } => self.db.drop_user(name).or_at(*at)?,
            UserStatement::Owner { name: (name, at) } => self.set_owner(name).or_at(*at)?,
            UserStatement::Members { members: (members, at) } => self.reconfigure(members).or_at(*at)?,
            UserStatement::Primary { member: (member, at) } => self.hand_over(*member).or_at(*at)?,
            // Run by `backup_statement`.
            UserStatement::Backup { .. }
            | UserStatement::RestorePoint { .. }
            | UserStatement::Rescan { .. }
            | UserStatement::CreateCopy { .. }
            | UserStatement::DropCopy { .. } => {}
        }
        Ok(Completion::Success)
    }

    /// ALTER DATABASE REPLICATION PRIMARY TO, which hands the group's
    /// primacy on outside a transaction (`Database::hand_over`).
    fn hand_over(&self, member: u32) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            return fail(
                Code::TransactionState,
                "[EXTENSION] the group's primacy is handed on outside a transaction: commit or roll back first",
            );
        }
        self.db.hand_over(member)
    }

    /// ALTER DATABASE REPLICATION MEMBERS, which reconfigures the group
    /// outside a transaction (`Database::reconfigure`).
    fn reconfigure(&self, members: &str) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            return fail(Code::TransactionState, "[EXTENSION] the group is reconfigured outside a transaction: commit or roll back first");
        }
        self.db.reconfigure(members)
    }
}

/// `members`, as ALTER DATABASE REPLICATION MEMBERS names them. Each is
/// `number=host:port`, and they are parted by commas. A number 0 or twice,
/// or an address not `host:port`, is refused (SQLCODE -103).
fn parse_members(members: &str) -> Result<Vec<(u32, String)>> {
    let mut parsed: Vec<(u32, String)> = Vec::new();
    for item in members.split(',') {
        let (number, address) = item.split_once('=').ok_or_else(|| malformed(item, "is not number=host:port"))?;
        let number: u32 = number.trim().parse().map_err(|_| malformed(item, "has no member number"))?;
        let address = address.trim();
        let (_, port) = address.rsplit_once(':').ok_or_else(|| malformed(item, "has no host:port"))?;
        if number == 0 || port.parse::<u16>().is_err() {
            return Err(malformed(item, "names member 0, or no port"));
        }
        if parsed.iter().any(|(known, _)| *known == number) {
            return Err(malformed(item, "names a member twice"));
        }
        parsed.push((number, address.to_owned()));
    }
    Ok(parsed)
}

/// The error of a members list refused.
fn malformed(item: &str, why: &str) -> SqlError {
    SqlError::new(Code::SyntaxRule, format!("[EXTENSION] RULES.md D57: in REPLICATION MEMBERS, '{}' {why}", item.trim()))
}
