//! \[EXTENSION\] Statements of users and of the database's owner (RULES.md
//! D43). ISO/IEC 9075:1992 has none, since which identifiers are
//! authorization identifiers is implementation-defined [§5.4; Annex B,
//! item 41]. In its notation:
//!
//! ```text
//! <user definition> ::=
//!       CREATE USER <authorization identifier> [ WITH ] PASSWORD <character string literal>
//!       [ <user property>... ]
//! <alter user statement> ::=
//!       ALTER USER <authorization identifier> [ WITH ] PASSWORD <character string literal>
//!     | ALTER USER <authorization identifier> [ NO ] CREATE ROLE
//!     | ALTER USER <authorization identifier> <user property>...
//! <user property> ::= <user limit> | <default role>
//! <default role> ::=
//!       DEFAULT ROLE <role name>
//!     | NO DEFAULT ROLE
//! <user limit> ::=
//!       <limited resource> LIMIT <unsigned integer>
//!     | NO <limited resource> LIMIT
//! <limited resource> ::= CONNECTION | STATEMENT | WORKER
//! <drop user statement> ::=
//!       DROP USER <authorization identifier>
//! <alter database statement> ::=
//!       ALTER DATABASE OWNER TO <authorization identifier>
//!     | ALTER DATABASE REPLICATION MEMBERS <character string literal>
//!     | ALTER DATABASE REPLICATION PRIMARY TO <unsigned integer>
//! ```
//!
//! An `<authorization identifier>` is an `<identifier>` [§5.4]. DATABASE,
//! PASSWORD, OWNER, REPLICATION, MEMBERS, ROLE, STATEMENT, WORKER and LIMIT
//! are `<non-reserved word>`s of these extensions. A `<user limit>` names
//! each resource at most once (RULES.md D1485), and a `<default role>` is
//! written at most once (RULES.md D2600).

use super::Parser;
use crate::ast::{DefaultRole, LimitedResource, SqlStatement, UserLimit, UserStatement};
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

/// What a statement of users sets beside a password, its `<user limit>`s
/// and its `<default role>` if written.
type Properties = (Vec<UserLimit>, Option<DefaultRole>);

impl Parser {
    /// `<user definition>`, after CREATE USER.
    pub(super) fn user_definition(&mut self) -> Result<SqlStatement> {
        let at = self.here();
        let name = (self.identifier()?, at);
        let password = self.password()?;
        let (limits, role) = self.user_properties(false)?;
        Ok(SqlStatement::User(UserStatement::Create { name, password, limits, role }))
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
        let password = self.password()?;
        Ok(SqlStatement::User(UserStatement::Alter { name, password }))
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

    /// `[ WITH ] PASSWORD <character string literal>`. It gives the
    /// literal's value.
    fn password(&mut self) -> Result<String> {
        self.accept_kw(kw::WITH);
        if !self.accept_word("PASSWORD") {
            return Err(self.syntax("expected PASSWORD"));
        }
        let Tok::CharacterString(password) = self.peek().clone() else {
            return Err(self.syntax("expected a <character string literal>"));
        };
        self.advance();
        Ok(password)
    }
}
