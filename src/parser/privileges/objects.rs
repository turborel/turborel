//! \[EXTENSION\] RULES.md D3030 GRANT and REVOKE of privileges on a
//! `<schema object set>`, the objects a schema holds now or those created
//! in it from now on. SQL:2023 has no such statement, so its BNF is
//! Turborel's, in the standard's notation.
//!
//! ```text
//! <schema privilege statement> ::=
//!     GRANT <privileges> ON <schema object set>
//!       TO <grantee> [ { <comma> <grantee> }... ]
//!       [ WITH GRANT OPTION ] [ GRANTED BY <grantor> ]
//!   | REVOKE [ GRANT OPTION FOR ] <privileges> ON <schema object set>
//!       FROM <grantee> [ { <comma> <grantee> }... ]
//!       [ GRANTED BY <grantor> ] <drop behavior>
//! <schema object set> ::=
//!     { ALL | FUTURE } <schema object kind> IN <schema scope>
//! <schema object kind> ::= TABLES | VIEWS | SEQUENCES
//! <schema scope> ::=
//!     SCHEMA <schema name>
//!   | ALL SCHEMAS
//!   | SCHEMAS OWNED BY <authorization identifier>
//! ```
//!
//! FUTURE, TABLES, VIEWS, SEQUENCES, SCHEMAS and OWNED are words, not
//! reserved ones, so a table may still have any of those names. ALL is
//! reserved, and FUTURE names the set only before one of the kinds. ALL
//! SCHEMAS and SCHEMAS OWNED BY take every schema, or every one an
//! identifier owns, those created later too (RULES.md D3250).

use super::super::Parser;
use crate::ast::{
    ObjectSet, PrivilegeDefinition, PrivilegeObject, RevokeStatement, SchemaObjects, SchemaPrivileges, SchemaScope, TableName,
};
use crate::error::Result;
use crate::lexer::{Tok, delim, kw};

/// The `<non-reserved word>` FUTURE of a `<schema object set>`.
const FUTURE: &str = "FUTURE";
/// The `<non-reserved word>` SCHEMAS of a `<schema scope>`.
const SCHEMAS: &str = "SCHEMAS";
/// The `<non-reserved word>` OWNED of a `<schema scope>`.
const OWNED: &str = "OWNED";
/// The `<non-reserved word>`s of the `<schema object kind>`s, each with its
/// kind.
const KINDS: [(&str, SchemaObjects); 3] =
    [("TABLES", SchemaObjects::Tables), ("VIEWS", SchemaObjects::Views), ("SEQUENCES", SchemaObjects::Sequences)];

/// The `<schema object kind>` the token `t` names, if it names one.
fn kind_of(t: &Tok) -> Option<SchemaObjects> {
    let Tok::Identifier(word) = t else { return None };
    KINDS.iter().find(|(name, _)| name == word).map(|(_, kind)| *kind)
}

impl Parser {
    /// Whether the GRANT or REVOKE next is of a `<schema object set>`. It
    /// is if ALL or FUTURE and then a `<schema object kind>` follow its
    /// first ON outside parentheses.
    pub(in crate::parser) fn at_schema_privileges(&self) -> bool {
        if !self.is_kw(kw::GRANT) && !self.is_kw(kw::REVOKE) {
            return false;
        }
        let Some(on) = self.first_on() else { return false };
        let set = self.peek_at(on.saturating_add(1));
        let all_or_future = matches!(set, Tok::KeyWord(kw::ALL)) || matches!(set, Tok::Identifier(w) if w == FUTURE);
        all_or_future && kind_of(self.peek_at(on.saturating_add(2))).is_some()
    }

    /// How many tokens after the next one the first ON outside parentheses
    /// is, if the statement has one.
    fn first_on(&self) -> Option<usize> {
        let mut depth = 0_usize;
        for n in 1.. {
            let t = self.peek_at(n);
            if matches!(t, Tok::End) {
                return None;
            }
            if matches!(t, Tok::Delimiter(delim::LEFT_PAREN)) {
                depth = depth.saturating_add(1);
            } else if matches!(t, Tok::Delimiter(delim::RIGHT_PAREN)) {
                depth = depth.saturating_sub(1);
            } else if depth == 0 && matches!(t, Tok::KeyWord(kw::ON)) {
                return Some(n);
            }
        }
        None
    }

    /// `<schema privilege statement>`, from GRANT or REVOKE.
    pub(in crate::parser) fn schema_privileges(&mut self) -> Result<SchemaPrivileges> {
        if !self.accept_kw(kw::GRANT) {
            return self.revoke_on_set();
        }
        let (actions, methods) = self.privileges()?;
        let set = self.object_set()?;
        self.expect_kw(kw::TO)?;
        let grantees = self.grantees()?;
        let grant_option = self.accept_kw(kw::WITH);
        if grant_option {
            self.expect_kw(kw::GRANT)?;
            self.expect_kw(kw::OPTION)?;
        }
        let grantor = self.granted_by()?;
        let (table, object) = (set_table(&set), set_object(set.kind));
        let p = PrivilegeDefinition {
            actions,
            table,
            object,
            parameters: None,
            grantees,
            grant_option,
            hierarchy_option: false,
            grantor,
            methods,
            udt: None,
        };
        Ok(SchemaPrivileges::Grant(set, p))
    }

    /// REVOKE \[GRANT OPTION FOR\] `<privileges>` ON `<schema object set>`
    /// FROM `<grantee>` \[{, `<grantee>`}...\] \[GRANTED BY `<grantor>`\]
    /// `<drop behavior>`, from REVOKE.
    fn revoke_on_set(&mut self) -> Result<SchemaPrivileges> {
        self.expect_kw(kw::REVOKE)?;
        let grant_option_for = self.accept_kw(kw::GRANT);
        if grant_option_for {
            self.expect_kw(kw::OPTION)?;
            self.expect_kw(kw::FOR)?;
        }
        let (actions, methods) = self.privileges()?;
        let set = self.object_set()?;
        self.expect_kw(kw::FROM)?;
        let grantees = self.grantees()?;
        let grantor = self.granted_by()?;
        let behavior = self.drop_behavior()?;
        let (table, object) = (set_table(&set), set_object(set.kind));
        let r = RevokeStatement {
            grant_option_for,
            hierarchy_option_for: false,
            actions,
            table,
            object,
            parameters: None,
            grantees,
            grantor,
            methods,
            udt: None,
            behavior,
        };
        Ok(SchemaPrivileges::Revoke(set, r))
    }

    /// ON `<schema object set>`.
    fn object_set(&mut self) -> Result<ObjectSet> {
        self.expect_kw(kw::ON)?;
        let future = !self.accept_kw(kw::ALL);
        if future && !self.accept_word(FUTURE) {
            return Err(self.syntax("expected ALL or FUTURE"));
        }
        let Some(kind) = kind_of(self.peek()) else { return Err(self.syntax("expected TABLES, VIEWS or SEQUENCES")) };
        self.advance();
        self.expect_kw(kw::IN)?;
        let start = self.here();
        if self.accept_kw(kw::SCHEMA) {
            let (catalog, schema, at) = self.schema_name()?;
            return Ok(ObjectSet { future, kind, catalog, scope: SchemaScope::Schema(schema), at });
        }
        let scope = if self.accept_kw(kw::ALL) {
            self.expect_word(SCHEMAS)?;
            SchemaScope::All
        } else if self.accept_word(SCHEMAS) {
            self.expect_word(OWNED)?;
            self.expect_kw(kw::BY)?;
            SchemaScope::OwnedBy(self.identifier()?)
        } else {
            return Err(self.syntax("expected SCHEMA, ALL SCHEMAS or SCHEMAS OWNED BY"));
        };
        Ok(ObjectSet { future, kind, catalog: None, scope, at: start })
    }
}

/// The object name of a statement on `set`. It is the schema's, or none of
/// a set of many schemas, with no identifier yet.
fn set_table(set: &ObjectSet) -> TableName {
    TableName { auth: set.scope.schema().map(str::to_owned), ident: String::new(), at: set.at }
}

/// What each object of a set of `kind` is, as a grant names it.
const fn set_object(kind: SchemaObjects) -> PrivilegeObject {
    match kind {
        SchemaObjects::Tables | SchemaObjects::Views => PrivilegeObject::Table,
        SchemaObjects::Sequences => PrivilegeObject::Sequence,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::{Action, DropBehavior, SchemaObjects, SchemaPrivileges, SchemaStatement, SqlStatement};
    use crate::error::{Code, Result};
    use crate::parser::Parser;

    /// `text`, parsed as one statement.
    fn parsed(text: &str) -> Result<SqlStatement> {
        let mut parser = Parser::new(text)?;
        let statement = parser.sql_statement()?;
        parser.end()?;
        Ok(statement)
    }

    /// The statement on a schema object set `text` is.
    fn on_set(text: &str) -> SchemaPrivileges {
        let Ok(SqlStatement::Schema { statement: SchemaStatement::SchemaPrivileges(s), .. }) = parsed(text) else {
            panic!("{text} is no statement on a schema object set")
        };
        *s
    }

    /// Verifies: [EXTENSION] RULES.md D3030. GRANT and REVOKE on a schema
    /// object set parse, of ALL and FUTURE and of each kind, with their
    /// grantees, grant option, grantor and drop behavior. The set's schema
    /// is the object name's, its identifier empty.
    #[test]
    fn statements_on_a_schema_object_set_parse() {
        let SchemaPrivileges::Grant(set, p) =
            on_set("GRANT SELECT, INSERT ON FUTURE TABLES IN SCHEMA S TO R, PUBLIC WITH GRANT OPTION GRANTED BY CURRENT_ROLE")
        else {
            panic!("no grant")
        };
        assert!(set.future && set.kind == SchemaObjects::Tables && set.scope.schema() == Some("S") && set.catalog.is_none());
        assert_eq!(p.actions, Some(vec![Action::Select, Action::Insert(None)]));
        assert_eq!((p.grantees, p.grant_option, p.grantor.is_some()), (vec![Some("R".to_owned()), None], true, true));
        assert_eq!((p.table.auth.as_deref(), p.table.ident.as_str()), (Some("S"), ""));
        let SchemaPrivileges::Grant(views, all) = on_set("GRANT ALL PRIVILEGES ON ALL VIEWS IN SCHEMA C.S TO R") else {
            panic!("no grant")
        };
        assert!(!views.future && views.kind == SchemaObjects::Views && views.catalog.as_deref() == Some("C") && all.actions.is_none());
        let SchemaPrivileges::Revoke(sequences, r) = on_set("REVOKE GRANT OPTION FOR USAGE ON FUTURE SEQUENCES IN SCHEMA S FROM R CASCADE")
        else {
            panic!("no revoke")
        };
        let revoked = sequences.future && sequences.kind == SchemaObjects::Sequences;
        assert!(revoked && r.grant_option_for && r.behavior == DropBehavior::Cascade);
    }

    /// Verifies: [EXTENSION] RULES.md D3030. FUTURE and the kinds are no
    /// reserved words, so a table FUTURE is granted on as before, and a
    /// set must name its kind, IN SCHEMA and, of REVOKE, a drop behavior
    /// (SQLCODE -102).
    #[test]
    fn a_schema_object_set_is_read_only_where_written_whole() {
        assert!(matches!(parsed("GRANT SELECT ON FUTURE TO R"), Ok(SqlStatement::Schema { statement: SchemaStatement::Grant(_), .. })));
        assert!(matches!(parsed("GRANT SELECT ON TABLES TO R"), Ok(SqlStatement::Schema { statement: SchemaStatement::Grant(_), .. })));
        for bad in [
            "GRANT SELECT ON FUTURE TABLES S TO R",
            "GRANT SELECT ON ALL TABLES IN S TO R",
            "REVOKE SELECT ON FUTURE TABLES IN SCHEMA S FROM R",
            "GRANT SELECT ON FUTURE TABLES IN SCHEMA S TO R WITH HIERARCHY OPTION",
        ] {
            assert_eq!(parsed(bad).err().map(|e| e.code), Some(Code::Syntax), "{bad}");
        }
    }

    /// Verifies: [EXTENSION] RULES.md D3030. A schema object set is no
    /// `<schema element>`, so CREATE SCHEMA refuses one (SQLCODE -102).
    #[test]
    fn a_schema_definition_grants_on_no_schema_object_set() {
        let mut parser = Parser::new("CREATE SCHEMA AUTHORIZATION S GRANT SELECT ON FUTURE TABLES IN SCHEMA S TO R").unwrap();
        let refused = parser.schema().unwrap_err();
        assert_eq!(refused.code, Code::Syntax);
        assert!(refused.msg.contains("statement of its own"), "{}", refused.msg);
    }
}
