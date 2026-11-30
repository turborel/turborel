//! \[EXTENSION\] Statements of users and of the database's owner (RULES.md
//! D43). ISO/IEC 9075:1992 has none, since which identifiers are
//! authorization identifiers is implementation-defined [§5.4; Annex B,
//! item 41]. In its notation:
//!
//! ```text
//! <user definition> ::=
//!       CREATE USER <authorization identifier> [ WITH ] PASSWORD <character string literal>
//! <alter user statement> ::=
//!       ALTER USER <authorization identifier> [ WITH ] PASSWORD <character string literal>
//!     | ALTER USER <authorization identifier> [ NO ] CREATE ROLE
//! <drop user statement> ::=
//!       DROP USER <authorization identifier>
//! <alter database statement> ::=
//!       ALTER DATABASE OWNER TO <authorization identifier>
//!     | ALTER DATABASE REPLICATION MEMBERS <character string literal>
//!     | ALTER DATABASE REPLICATION PRIMARY TO <unsigned integer>
//! ```
//!
//! An `<authorization identifier>` is an `<identifier>` [§5.4]. DATABASE,
//! PASSWORD, OWNER, REPLICATION, MEMBERS and ROLE are `<non-reserved
//! word>`s of these extensions.

use super::Parser;
use crate::ast::{SqlStatement, UserStatement};
use crate::error::Result;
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

/// The `<non-reserved word>` after CREATE of an `<alter user statement>`,
/// and of the statements of roles [ISO/IEC 9075-2:2023 §12.4].
pub(super) const ROLE: &str = "ROLE";

impl Parser {
    /// `<user definition>`, after CREATE USER.
    pub(super) fn user_definition(&mut self) -> Result<SqlStatement> {
        let at = self.here();
        let name = (self.identifier()?, at);
        let password = self.password()?;
        Ok(SqlStatement::User(UserStatement::Create { name, password }))
    }

    /// `<alter user statement>` or `<drop user statement>`, after ALTER
    /// USER or DROP USER, as `alter` says.
    pub(super) fn alter_or_drop_user(&mut self, alter: bool) -> Result<SqlStatement> {
        let at = self.here();
        let name = (self.identifier()?, at);
        if !alter {
            return Ok(SqlStatement::User(UserStatement::Drop { name }));
        }
        let allowed = !self.accept_kw(kw::NO);
        if self.accept_kw(kw::CREATE) {
            if !self.accept_word(ROLE) {
                return Err(self.syntax("expected ROLE"));
            }
            return Ok(SqlStatement::User(UserStatement::RoleCreator { name, allowed }));
        }
        if !allowed {
            return Err(self.syntax("expected CREATE ROLE"));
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
