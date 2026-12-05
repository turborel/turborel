//! \[EXTENSION\] COMMENT ON, which sets or takes away the remark on a named
//! object (RULES.md D3580). No standard has it. In the standard's notation:
//!
//! ```text
//! <comment statement> ::=
//!       COMMENT ON <commented object> IS <comment text>
//! <comment text> ::= <character string literal> | NULL
//! <commented object> ::=
//!       SCHEMA <schema name>
//!     | TABLE <table name>
//!     | VIEW <table name>
//!     | COLUMN <table name> <period> <column name>
//!     | CONSTRAINT <constraint name> ON <table name>
//!     | CONSTRAINT <constraint name> ON DOMAIN <domain name>
//!     | ASSERTION <constraint name>
//!     | DOMAIN <domain name>
//!     | COLLATION <collation name>
//!     | SEQUENCE <sequence generator name>
//!     | TYPE <schema-resolved user-defined type name>
//!     | <specific routine designator>
//!     | TRIGGER <trigger name>
//!     | MODULE <SQL-server module name>
//!     | INDEX <index name>
//!     | PROPERTY GRAPH <property graph name>
//!     | GRAPH TYPE <graph type name>
//!     | GRAPH <graph name>
//!     | [ EMBEDDING | EXTERNAL ] MODEL <model name>
//!     | VECTOR PIPELINE <pipeline name>
//!     | EXTENSION <extension name>
//!     | XML SCHEMA <registered XML Schema name>
//!     | XQUERY MODULE <XQuery module name>
//!     | ROLE <role name>
//!     | USER <authorization identifier>
//!     | DATABASE <catalog name>
//! ```
//!
//! COMMENT is a `<non-reserved word>`, read as the statement's first word
//! only where ON follows it, so a table or a column may be named COMMENT.
//! The `<specific routine designator>` is ISO/IEC 9075-2:2023 §10.6's, as
//! DROP reads it (`parser/routines/designator.rs`). The words of the kinds
//! that are no `<key word>` are read as they are elsewhere.

use super::Parser;
use crate::ast::{CommentObject, CommentStatement, SchemaStatement, SqlStatement, TableName};
use crate::error::Result;
use crate::lexer::{Tok, delim, kw};

/// \[EXTENSION\] The `<non-reserved word>` that begins a `<comment
/// statement>`.
pub(super) const COMMENT: &str = "COMMENT";

/// Whether the tokens `first` and `second` begin a `<comment statement>`,
/// not a query. They do if they are COMMENT, then ON. ON is reserved, and
/// no table's name is followed by it in a `<joined table>`.
pub(super) fn begins_comment(first: Option<&Tok>, second: Option<&Tok>) -> bool {
    matches!((first, second), (Some(Tok::Identifier(w)), Some(Tok::KeyWord(kw::ON))) if w == COMMENT)
}

impl Parser {
    /// Whether a `<comment statement>` begins here, at COMMENT and then ON.
    pub(super) fn at_comment(&self) -> bool {
        self.is_word(COMMENT) && self.next_is_kw(kw::ON)
    }

    /// `<comment statement>`, as a schema statement with its text.
    ///
    /// # Errors
    ///
    /// The text is not one.
    pub(super) fn comment_statement(&mut self) -> Result<SqlStatement> {
        let start = self.here();
        self.advance();
        self.expect_kw(kw::ON)?;
        let object = self.commented_object()?;
        self.expect_kw(kw::IS)?;
        let text = if self.accept_kw(kw::NULL) { None } else { Some(self.character_string_literal("<comment text>")?) };
        let statement = SchemaStatement::Comment(Box::new(CommentStatement { object, text }));
        Ok(SqlStatement::Schema { statement, text: self.text_from(start) })
    }

    /// `<commented object>`.
    fn commented_object(&mut self) -> Result<CommentObject> {
        if let Some(object) = self.commented_table_object()? {
            return Ok(object);
        }
        if let Some(object) = self.commented_schema_object()? {
            return Ok(object);
        }
        if let Some(object) = self.commented_other_object()? {
            return Ok(object);
        }
        if let Some(object) = self.commented_identified_object()? {
            return Ok(object);
        }
        Err(self.syntax("expected the kind of object a remark is on, as TABLE, COLUMN or SCHEMA, after COMMENT ON"))
    }

    /// A schema, a table, a view, a column or a constraint, if one is next.
    fn commented_table_object(&mut self) -> Result<Option<CommentObject>> {
        if self.accept_kw(kw::SCHEMA) {
            let (catalog, name, at) = self.schema_name()?;
            return Ok(Some(CommentObject::Schema { catalog, name, at }));
        }
        if self.accept_kw(kw::TABLE) {
            return Ok(Some(CommentObject::Table(self.table_name()?)));
        }
        if self.accept_kw(kw::VIEW) {
            return Ok(Some(CommentObject::View(self.table_name()?)));
        }
        if self.accept_kw(kw::COLUMN) {
            let (table, column) = self.commented_column()?;
            return Ok(Some(CommentObject::Column(table, column)));
        }
        if !self.accept_kw(kw::CONSTRAINT) {
            return Ok(None);
        }
        let name = self.table_name()?;
        self.expect_kw(kw::ON)?;
        if self.accept_kw(kw::DOMAIN) {
            return Ok(Some(CommentObject::DomainConstraint(name, self.table_name()?)));
        }
        Ok(Some(CommentObject::TableConstraint(name, self.table_name()?)))
    }

    /// `<table name>` `<period>` `<column name>`. Of two identifiers the
    /// first is the table, of three the first is its schema.
    fn commented_column(&mut self) -> Result<(TableName, String)> {
        let at = self.here();
        let first = self.identifier()?;
        self.expect_delim(delim::PERIOD)?;
        let second = self.identifier()?;
        if !self.accept_delim(delim::PERIOD) {
            return Ok((TableName { auth: None, ident: first, at }, second));
        }
        Ok((TableName { auth: Some(first), ident: second, at }, self.identifier()?))
    }

    /// An object of a schema that is not a table's, if one is next.
    fn commented_schema_object(&mut self) -> Result<Option<CommentObject>> {
        let named: Option<fn(TableName) -> CommentObject> = if self.accept_kw(kw::ASSERTION) {
            Some(CommentObject::Assertion)
        } else if self.accept_kw(kw::DOMAIN) {
            Some(CommentObject::Domain)
        } else if self.accept_kw(kw::COLLATION) {
            Some(CommentObject::Collation)
        } else if self.accept_word(super::sequences::SEQUENCE) {
            Some(CommentObject::Sequence)
        } else if self.accept_word(super::user_types::TYPE) {
            Some(CommentObject::Type)
        } else if self.accept_word(super::triggers::TRIGGER) {
            Some(CommentObject::Trigger)
        } else if self.accept_kw(kw::MODULE) {
            Some(CommentObject::Module)
        } else if self.accept_xml_schema() {
            Some(CommentObject::XmlSchema)
        } else if self.accept_xquery_module() {
            Some(CommentObject::XQueryModule)
        } else {
            None
        };
        if let Some(object) = named {
            return Ok(Some(object(self.table_name()?)));
        }
        if self.next_is_routine_designator() {
            return Ok(Some(CommentObject::Routine(self.routine_designator()?)));
        }
        Ok(None)
    }

    /// A graph, a model or a pipeline, if one is next.
    fn commented_other_object(&mut self) -> Result<Option<CommentObject>> {
        let graph = self.is_word(super::gql::PROPERTY) && self.peek_word(1, super::gql::GRAPH);
        let model = self.accept_word(super::embedding::EMBEDDING) || self.accept_kw(kw::EXTERNAL);
        let named: Option<fn(TableName) -> CommentObject> = if graph {
            self.advance();
            self.advance();
            Some(CommentObject::PropertyGraph)
        } else if self.accept_word(super::gql::GRAPH) {
            Some(if self.accept_word(super::user_types::TYPE) { CommentObject::GraphType } else { CommentObject::GqlGraph })
        } else if model || self.is_word(super::embedding::MODEL) {
            self.expect_word(super::embedding::MODEL)?;
            Some(CommentObject::Model)
        } else if self.accept_word(super::embedding::VECTOR) {
            self.expect_word(super::embedding::PIPELINE)?;
            Some(CommentObject::Pipeline)
        } else {
            None
        };
        let Some(object) = named else { return Ok(None) };
        Ok(Some(object(self.table_name()?)))
    }

    /// An index, an extension, a role, a user or the database, each named
    /// by an identifier alone, if one is next.
    fn commented_identified_object(&mut self) -> Result<Option<CommentObject>> {
        let identified: Option<fn(String, usize) -> CommentObject> = if self.accept_word(super::graph_ddl::INDEX) {
            Some(CommentObject::Index)
        } else if self.accept_word(super::extension::EXTENSION) {
            Some(CommentObject::Extension)
        } else if self.accept_word(super::users::ROLE) {
            Some(CommentObject::Role)
        } else if self.accept_kw(kw::USER) {
            Some(CommentObject::User)
        } else if self.accept_word(super::users::DATABASE) {
            Some(CommentObject::Database)
        } else {
            None
        };
        let Some(object) = identified else { return Ok(None) };
        let at = self.here();
        Ok(Some(object(self.identifier()?, at)))
    }

    /// Whether the token `n` ahead is the word `word`, no `<key word>`.
    fn peek_word(&self, n: usize, word: &str) -> bool {
        matches!(self.peek_at(n), crate::lexer::Tok::Identifier(w) if w == word)
    }
}

// Unit tests of the parsing of COMMENT ON (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
