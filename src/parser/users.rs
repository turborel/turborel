//! \[EXTENSION\] Statements of users and of the database's owner (RULES.md
//! D43). ISO/IEC 9075:1992 has none, since which identifiers are
//! authorization identifiers is implementation-defined [§5.4; Annex B,
//! item 41]. In its notation:
//!
//! ```text
//! <user definition> ::=
//!       CREATE USER <authorization identifier> [ WITH ]
//!       { PASSWORD <character string literal> [ OR CERTIFICATE ] | CERTIFICATE }
//!       [ <user property>... ]
//! <alter user statement> ::=
//!       ALTER USER <authorization identifier> [ WITH ] PASSWORD <character string literal>
//!     | ALTER USER <authorization identifier> SIGN IN BY <sign-in mechanisms>
//!     | ALTER USER <authorization identifier> [ NO ] CREATE ROLE
//!     | ALTER USER <authorization identifier> [ NOT ] PROTECTED
//!     | ALTER USER <authorization identifier> <user property>...
//!     | ALTER USER <authorization identifier> SET STATEMENT LOG { ON | OFF }
//! <user property> ::= <user limit> | <default role>
//! <default role> ::=
//!       DEFAULT ROLE <role name>
//!     | NO DEFAULT ROLE
//! <user limit> ::=
//!       <limited resource> LIMIT <unsigned integer>
//!     | NO <limited resource> LIMIT
//! <limited resource> ::= CONNECTION | STATEMENT | WORKER
//! <sign-in mechanisms> ::=
//!       PASSWORD [ <character string literal> ] [ OR CERTIFICATE ]
//!     | CERTIFICATE
//! <drop user statement> ::=
//!       DROP USER <authorization identifier>
//! <alter database statement> ::=
//!       ALTER DATABASE OWNER TO <authorization identifier>
//!     | ALTER DATABASE REPLICATION MEMBERS <character string literal>
//!     | ALTER DATABASE REPLICATION PRIMARY TO <unsigned integer>
//! ```
//!
//! An `<authorization identifier>` is an `<identifier>` [§5.4]. DATABASE,
//! PASSWORD, OWNER, REPLICATION, MEMBERS, ROLE, STATEMENT, WORKER, LIMIT,
//! CERTIFICATE, SIGN, PROTECTED, LOG and OFF are `<non-reserved word>`s
//! of these extensions. A
//! `<user limit>` names each resource at most once (RULES.md D1485), and a
//! `<default role>` is written at most once (RULES.md D2600). How a user
//! signs in is RULES.md D2734 and D2735, a user protected RULES.md D3062,
//! and a user's log of statements RULES.md D2980.

use super::Parser;
use crate::ast::{DefaultRole, LimitedResource, SignInBy, SqlStatement, UserLimit, UserStatement};
use crate::error::{Code, Result, SqlError};
use crate::lexer::{Tok, kw};

/// The `<non-reserved word>` after ALTER of an `<alter database statement>`.
pub(super) const DATABASE: &str = "DATABASE";

/// The `<non-reserved word>` of an `<alter database statement>` before TO.
const OWNER: &str = "OWNER";
/// The `<non-reserved word>` of an `<alter database statement>` of the
/// replication group's members.
const REPLICATION: &str = "REPLICATION";
/// The `<non-reserved word>` after REPLICATION, before the members.
const MEMBERS: &str = "MEMBERS";

/// The `<non-reserved word>` after CREATE or DEFAULT of an `<alter user
/// statement>`, and of the statements of roles [ISO/IEC 9075-2:2023 §12.4].
pub(super) const ROLE: &str = "ROLE";

/// The `<non-reserved word>`s of a `<user limit>`, its resources that are
/// no `<key word>` and the word after them.
const STATEMENT: &str = "STATEMENT";
const WORKER: &str = "WORKER";
const LIMIT: &str = "LIMIT";

/// The `<non-reserved word>`s of how a user signs in (RULES.md D2734).
const PASSWORD: &str = "PASSWORD";
const CERTIFICATE: &str = "CERTIFICATE";
const SIGN: &str = "SIGN";

/// The `<non-reserved word>` of a user the owner protects (RULES.md D3062).
const PROTECTED: &str = "PROTECTED";
/// The `<non-reserved word>`s of a user's log of statements, after SET
/// STATEMENT (RULES.md D2980).
const LOG: &str = "LOG";
const OFF: &str = "OFF";

/// What a statement of users sets beside how the user signs in, its `<user
/// limit>`s and its `<default role>` if written.
type Properties = (Vec<UserLimit>, Option<DefaultRole>);

impl Parser {
    /// `<user definition>`, after CREATE USER.
    pub(super) fn user_definition(&mut self) -> Result<SqlStatement> {
        let at = self.here();
        let name = (self.identifier()?, at);
        self.accept_kw(kw::WITH);
        let (password, certificate) = if self.accept_word(CERTIFICATE) {
            (None, true)
        } else {
            let password = self.password("PASSWORD or CERTIFICATE")?;
            (Some(password), self.or_certificate()?)
        };
        let (limits, role) = self.user_properties(false)?;
        Ok(SqlStatement::User(UserStatement::Create { name, password, certificate, limits, role }))
    }

    /// `<alter user statement>` or `<drop user statement>`, after ALTER
    /// USER or DROP USER, as `alter` says.
    pub(super) fn alter_or_drop_user(&mut self, alter: bool) -> Result<SqlStatement> {
        let at = self.here();
        let name = (self.identifier()?, at);
        if !alter {
            return Ok(SqlStatement::User(UserStatement::Drop { name }));
        }
        if self.at_user_property() {
            let (limits, role) = self.user_properties(true)?;
            return Ok(SqlStatement::User(UserStatement::Properties { name, limits, role }));
        }
        if self.accept_word(SIGN) {
            let by = self.sign_in_mechanisms()?;
            return Ok(SqlStatement::User(UserStatement::SignIn { name, by }));
        }
        if self.is_kw(kw::NOT) || self.is_word(PROTECTED) {
            let protected = !self.accept_kw(kw::NOT);
            if !self.accept_word(PROTECTED) {
                return Err(self.syntax("expected PROTECTED"));
            }
            return Ok(SqlStatement::User(UserStatement::Protected { name, protected }));
        }
        if self.accept_kw(kw::SET) {
            return self.statement_log(name);
        }
        let allowed = !self.accept_kw(kw::NO);
        if self.accept_kw(kw::CREATE) {
            if !self.accept_word(ROLE) {
                return Err(self.syntax("expected ROLE"));
            }
            return Ok(SqlStatement::User(UserStatement::RoleCreator { name, allowed }));
        }
        if !allowed {
            return Err(self.syntax("expected CREATE ROLE, DEFAULT ROLE or a <limited resource>"));
        }
        self.accept_kw(kw::WITH);
        let password = self.password(PASSWORD)?;
        Ok(SqlStatement::User(UserStatement::Alter { name, password }))
    }

    /// `STATEMENT LOG { ON | OFF }`, after SET of an `<alter user
    /// statement>` naming the user `name` (RULES.md D2980).
    fn statement_log(&mut self, name: (String, usize)) -> Result<SqlStatement> {
        if !self.accept_word(STATEMENT) {
            return Err(self.syntax("expected STATEMENT LOG"));
        }
        if !self.accept_word(LOG) {
            return Err(self.syntax("expected LOG"));
        }
        let on = if self.accept_kw(kw::ON) {
            true
        } else if self.accept_word(OFF) {
            false
        } else {
            return Err(self.syntax("expected ON or OFF"));
        };
        Ok(SqlStatement::User(UserStatement::StatementLog { name, on }))
    }

    /// `<alter database statement>`, after ALTER DATABASE.
    pub(super) fn alter_database(&mut self) -> Result<SqlStatement> {
        if self.accept_word(REPLICATION) {
            if self.accept_kw(kw::PRIMARY) {
                self.expect_kw(kw::TO)?;
                let at = self.here();
                let member = (self.unsigned_integer()?, at);
                return Ok(SqlStatement::User(UserStatement::Primary { member }));
            }
            if !self.accept_word(MEMBERS) {
                return Err(self.syntax("expected MEMBERS or PRIMARY"));
            }
            let at = self.here();
            let Tok::CharacterString(members) = self.peek().clone() else {
                return Err(self.syntax("expected the members, a character string literal"));
            };
            self.advance();
            return Ok(SqlStatement::User(UserStatement::Members { members: (members, at) }));
        }
        if !self.accept_word(OWNER) {
            return Err(self.syntax("expected OWNER or REPLICATION"));
        }
        self.expect_kw(kw::TO)?;
        let at = self.here();
        let name = (self.identifier()?, at);
        Ok(SqlStatement::User(UserStatement::Owner { name }))
    }

    /// Whether a `<user property>` is next: a `<limited resource>` or
    /// DEFAULT, or NO before one.
    fn at_user_property(&self) -> bool {
        let resource = |t: &Tok| match t {
            Tok::KeyWord(k) => *k == kw::CONNECTION || *k == kw::DEFAULT,
            Tok::Identifier(w) => w == STATEMENT || w == WORKER,
            Tok::ExactNumeric(_)
            | Tok::ApproximateNumeric(_)
            | Tok::CharacterString(_)
            | Tok::BinaryString(_)
            | Tok::Introducer(_)
            | Tok::LargeObjectLength(_)
            | Tok::Delimiter(_)
            | Tok::End => false,
        };
        resource(self.peek()) || (self.is_kw(kw::NO) && resource(self.peek_at(1)))
    }

    /// `<user property>`..., at least one if `required`, else none or
    /// more, up to the end of the statement. A resource named twice, or a
    /// second `<default role>`, is refused (SQLCODE -103).
    fn user_properties(&mut self, required: bool) -> Result<Properties> {
        let (mut limits, mut role): Properties = (Vec::new(), None);
        while (required && limits.is_empty() && role.is_none()) || self.at_user_property() {
            let at = self.here();
            if self.at_default_role() {
                if role.is_some() {
                    return Err(SqlError::at(Code::SyntaxRule, at, "[EXTENSION] RULES.md D2600: a <default role> is written once"));
                }
                role = Some(self.default_role()?);
                continue;
            }
            let limit = self.user_limit()?;
            if limits.iter().any(|(had, _)| *had == limit.0) {
                return Err(SqlError::at(Code::SyntaxRule, at, "[EXTENSION] RULES.md D1485: a <user limit> names each resource once"));
            }
            limits.push(limit);
        }
        Ok((limits, role))
    }

    /// Whether a `<default role>` is next: DEFAULT, or NO before it.
    fn at_default_role(&self) -> bool {
        self.is_kw(kw::DEFAULT) || (self.is_kw(kw::NO) && self.next_is_kw(kw::DEFAULT))
    }

    /// `<default role>`, the role's name and where it begins, or none of
    /// NO and where NO begins.
    fn default_role(&mut self) -> Result<DefaultRole> {
        let at = self.here();
        let none = self.accept_kw(kw::NO);
        self.expect_kw(kw::DEFAULT)?;
        if !self.accept_word(ROLE) {
            return Err(self.syntax("expected ROLE"));
        }
        if none {
            return Ok((None, at));
        }
        let named = self.here();
        Ok((Some(self.identifier()?), named))
    }

    /// `<user limit>`.
    fn user_limit(&mut self) -> Result<UserLimit> {
        let none = self.accept_kw(kw::NO);
        let resource = if self.accept_kw(kw::CONNECTION) {
            LimitedResource::Connection
        } else if self.accept_word(STATEMENT) {
            LimitedResource::Statement
        } else if self.accept_word(WORKER) {
            LimitedResource::Worker
        } else {
            return Err(self.syntax("expected CONNECTION, STATEMENT or WORKER"));
        };
        if !self.accept_word(LIMIT) {
            return Err(self.syntax("expected LIMIT"));
        }
        let most = if none { None } else { Some(self.unsigned_integer()?) };
        Ok((resource, most))
    }

    /// `PASSWORD <character string literal>`, after any WITH. It gives the
    /// literal's value. Without PASSWORD, it is refused as not what
    /// `expected` names.
    fn password(&mut self, expected: &str) -> Result<String> {
        if !self.accept_word(PASSWORD) {
            return Err(self.syntax(format!("expected {expected}")));
        }
        self.literal_password().ok_or_else(|| self.syntax("expected a <character string literal>"))
    }

    /// The `<character string literal>` after PASSWORD, if one is next.
    fn literal_password(&mut self) -> Option<String> {
        let Tok::CharacterString(password) = self.peek().clone() else { return None };
        self.advance();
        Some(password)
    }

    /// `[ OR CERTIFICATE ]`, whether it is written.
    fn or_certificate(&mut self) -> Result<bool> {
        if !self.accept_kw(kw::OR) {
            return Ok(false);
        }
        if !self.accept_word(CERTIFICATE) {
            return Err(self.syntax("expected CERTIFICATE"));
        }
        Ok(true)
    }

    /// IN BY `<sign-in mechanisms>`, after SIGN (RULES.md D2735).
    fn sign_in_mechanisms(&mut self) -> Result<SignInBy> {
        self.expect_kw(kw::IN)?;
        self.expect_kw(kw::BY)?;
        if self.accept_word(CERTIFICATE) {
            return Ok(SignInBy { password: None, certificate: true });
        }
        if !self.accept_word(PASSWORD) {
            return Err(self.syntax("expected PASSWORD or CERTIFICATE"));
        }
        let password = self.literal_password();
        Ok(SignInBy { password: Some(password), certificate: self.or_certificate()? })
    }
}
