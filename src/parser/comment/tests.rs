//! Unit tests of the Format of the `<comment statement>` (RULES.md D3580).
//! They cover each kind of `<commented object>`, NULL and a text, the
//! statement's text kept, and the refusals of what is not one.

use super::*;
use crate::ast::RoutineType;
use crate::error::Code;

/// The comment statement `text` parses to, and the text it keeps.
fn parsed(text: &str) -> (CommentStatement, String) {
    let statement = Parser::new(text).and_then(|mut p| p.sql_statement()).unwrap_or_else(|e| panic!("{text}: {e:?}"));
    let SqlStatement::Schema { statement: SchemaStatement::Comment(c), text: kept } = statement else {
        panic!("{text} is no comment statement")
    };
    (*c, kept)
}

/// The object `text`'s comment statement is on.
fn object(text: &str) -> CommentObject {
    parsed(text).0.object
}

/// Whether an object is of one kind.
type Is = fn(&CommentObject) -> bool;

/// The schema and name `name` was written with.
fn named(name: &TableName) -> (Option<&str>, &str) {
    (name.auth.as_deref(), name.ident.as_str())
}

/// Verifies: [EXTENSION] RULES.md D3580. A table, a view and a schema
/// are each read as their own kind of `<commented object>`, with the
/// names written, a schema's written or not, and a `<character string literal>` or NULL as its
/// `<comment text>`. The statement keeps its whole text, as the log
/// writes it.
#[test]
fn each_commented_object_is_read() {
    let (c, kept) = parsed("comment on table s.t is 'the orders'");
    assert!(matches!(&c.object, CommentObject::Table(t) if named(t) == (Some("S"), "T")));
    assert_eq!((c.text.as_deref(), kept.as_str()), (Some("the orders"), "comment on table s.t is 'the orders'"));
    assert_eq!(parsed("COMMENT ON VIEW V IS NULL").0.text, None);
    assert_eq!(parsed("COMMENT ON VIEW V IS ''").0.text.as_deref(), Some(""));
    assert!(matches!(object("COMMENT ON VIEW V IS 'x'"), CommentObject::View(v) if named(&v) == (None, "V")));
    let schema = object("COMMENT ON SCHEMA C.S IS 'x'");
    assert!(matches!(schema, CommentObject::Schema { catalog: Some(cat), name, .. } if cat == "C" && name == "S"));
}

/// Verifies: [EXTENSION] RULES.md D3580. A column, and a constraint on
/// a table or a domain, are each read with their parts.
#[test]
fn each_object_of_parts_is_read() {
    assert!(matches!(object("COMMENT ON COLUMN T.A IS 'x'"), CommentObject::Column(t, a) if named(&t) == (None, "T") && a == "A"));
    assert!(matches!(object("COMMENT ON COLUMN S.T.A IS 'x'"), CommentObject::Column(t, a) if named(&t) == (Some("S"), "T") && a == "A"));
    let on_table = object("COMMENT ON CONSTRAINT K ON S.T IS 'x'");
    assert!(matches!(on_table, CommentObject::TableConstraint(k, t) if k.ident == "K" && named(&t) == (Some("S"), "T")));
    let on_domain = object("COMMENT ON CONSTRAINT K ON DOMAIN D IS 'x'");
    assert!(matches!(on_domain, CommentObject::DomainConstraint(k, d) if k.ident == "K" && d.ident == "D"));
}

/// Verifies: [EXTENSION] RULES.md D3580. A routine is read by its
/// specific name or by its name and its parameters' types.
#[test]
fn a_routine_is_read_by_either_designator() {
    let routine = object("COMMENT ON SPECIFIC FUNCTION S.F_1 IS 'x'");
    assert!(matches!(routine, CommentObject::Routine(d) if d.specific && d.routine_type == RoutineType::Function && d.name.ident == "F_1"));
    let procedure = object("COMMENT ON PROCEDURE P (INTEGER) IS 'x'");
    assert!(matches!(procedure, CommentObject::Routine(d) if !d.specific && d.parameters.as_ref().is_some_and(|p| p.len() == 1)));
}

/// Verifies: [EXTENSION] RULES.md D3580. The kinds named by a word of
/// their own, each with its name.
#[test]
fn each_kind_named_by_its_words_is_read() {
    let by_name: [(&str, Is); 13] = [
        ("ASSERTION", |o| matches!(o, CommentObject::Assertion(_))),
        ("DOMAIN", |o| matches!(o, CommentObject::Domain(_))),
        ("COLLATION", |o| matches!(o, CommentObject::Collation(_))),
        ("SEQUENCE", |o| matches!(o, CommentObject::Sequence(_))),
        ("TYPE", |o| matches!(o, CommentObject::Type(_))),
        ("TRIGGER", |o| matches!(o, CommentObject::Trigger(_))),
        ("MODULE", |o| matches!(o, CommentObject::Module(_))),
        ("PROPERTY GRAPH", |o| matches!(o, CommentObject::PropertyGraph(_))),
        ("GRAPH TYPE", |o| matches!(o, CommentObject::GraphType(_))),
        ("GRAPH", |o| matches!(o, CommentObject::GqlGraph(_))),
        ("XML SCHEMA", |o| matches!(o, CommentObject::XmlSchema(_))),
        ("XQUERY MODULE", |o| matches!(o, CommentObject::XQueryModule(_))),
        ("VECTOR PIPELINE", |o| matches!(o, CommentObject::Pipeline(_))),
    ];
    for (words, is) in by_name {
        let found = object(&format!("COMMENT ON {words} S.N IS 'x'"));
        assert!(is(&found) && found.at() > 0, "{words}: {found:?}");
    }
    for words in ["MODEL", "EMBEDDING MODEL", "EXTERNAL MODEL"] {
        assert!(matches!(object(&format!("COMMENT ON {words} M IS 'x'")), CommentObject::Model(m) if m.ident == "M"), "{words}");
    }
    let by_identifier: [(&str, Is); 5] = [
        ("INDEX", |o| matches!(o, CommentObject::Index(n, _) if n == "N")),
        ("EXTENSION", |o| matches!(o, CommentObject::Extension(n, _) if n == "N")),
        ("ROLE", |o| matches!(o, CommentObject::Role(n, _) if n == "N")),
        ("USER", |o| matches!(o, CommentObject::User(n, _) if n == "N")),
        ("DATABASE", |o| matches!(o, CommentObject::Database(n, _) if n == "N")),
    ];
    for (word, is) in by_identifier {
        let found = object(&format!("COMMENT ON {word} n IS 'x'"));
        assert!(is(&found) && found.at() > 0, "{word}: {found:?}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3580. What is not a `<comment
/// statement>` is refused with SQLCODE -102: a kind not known, a text
/// that is no `<character string literal>`, IS left out, a column of no
/// table, a constraint of no ON, and words after the statement. COMMENT
/// without ON is no statement at all, so a table may be named COMMENT.
#[test]
fn what_is_no_comment_statement_is_refused() {
    for text in [
        "COMMENT ON THING T IS 'x'",
        "COMMENT ON TABLE T IS 3",
        "COMMENT ON TABLE T 'x'",
        "COMMENT ON COLUMN A IS 'x'",
        "COMMENT ON CONSTRAINT K IS 'x'",
        "COMMENT ON VECTOR P IS 'x'",
        "COMMENT ON TABLE T IS 'x' NULL",
        "COMMENT TABLE T IS 'x'",
    ] {
        let refused = Parser::new(text).and_then(|mut p| p.sql_statement()).map(|_| ()).unwrap_err();
        assert_eq!(refused.code, Code::Syntax, "{text}: {refused:?}");
    }
    let named_comment = Parser::new("DELETE FROM COMMENT WHERE COMMENT = 1").and_then(|mut p| p.sql_statement());
    assert!(named_comment.is_ok(), "{named_comment:?}");
}

/// Verifies: [EXTENSION] RULES.md D3580. COMMENT then ON begins a
/// statement a word begins, so a direct or prepared statement reads it as
/// one and not as a query. COMMENT alone, or before another word, does
/// not.
#[test]
fn comment_on_begins_a_word_statement() {
    let comment = Tok::Identifier(COMMENT.to_owned());
    assert!(crate::parser::begins_word_statement(Some(&comment), Some(&Tok::KeyWord(kw::ON))));
    assert!(!crate::parser::begins_word_statement(Some(&comment), Some(&Tok::KeyWord(kw::TABLE))));
    assert!(!crate::parser::begins_word_statement(Some(&comment), None));
}
