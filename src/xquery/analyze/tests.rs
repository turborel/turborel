//! Tests of the static analysis of queries [XQuery §2.2.3.1]. They test the
//! static context and the static errors it raises.

use crate::xquery::testing::{code_of, collations, evaluate, run, shown};
use crate::xquery::{Environment, Library, Query};

/// Verifies: [ISO/IEC 9075-14:2006 draft §10.20 SR2] [XQuery §2, Appendix
/// C.1] the predeclared prefixes, `sqlxml` among them, and the default
/// function namespace `fn`; a prefix of no statically known namespace
/// err:XPST0081, of a name test err:XPST0008.
#[test]
fn predeclared_namespaces() {
    let q = "declare function local:f() { 1 }; fn:true(), xs:integer('2'), xdt:untypedAtomic('3'), local:f(), true()";
    assert_eq!(run(q), "true 2 3 1 true");
    assert_eq!(run("<sqlxml:a/>"), "<sqlxml:a xmlns:sqlxml=\"http://standards.iso.org/iso/9075/2003/sqlxml\"/>");
    assert_eq!(code_of("<a/>/q:b"), "err:XPST0008");
    assert_eq!(code_of("q:b()"), "err:XPST0081");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §10.20 SR2d] the namespaces the
/// statement declares in scope are statically known, overriding the
/// predeclared ones, and its default the default element namespace; the
/// prolog's override them, its default element namespace of none an
/// element's [XQuery §4.13, §3.7.4].
#[test]
fn statement_namespaces() {
    let (library, collations) = (Library::builtin(), collations());
    let env = Environment {
        namespaces: vec![("p".to_owned(), "urn:p".to_owned()), ("xs".to_owned(), "urn:not-xs".to_owned())],
        default_element: Some("urn:d".to_owned()),
        variables: Vec::new(),
        library: &library,
        collations: &collations,
        schemas: Vec::new(),
        importable: Vec::new(),
        modules: Vec::new(),
        linked: Vec::new(),
        static_typing: false,
        passed: crate::xquery::Passed::default(),
    };
    assert!(Query::compile("<p:a/>, <b/>", &env).is_ok());
    assert!(Query::compile("xs:integer('1')", &env).is_err(), "xs is bound to another namespace");
    assert!(Query::compile("declare namespace xs = 'http://www.w3.org/2001/XMLSchema'; xs:integer('1')", &env).is_ok());
    let undeclared = Query::compile("declare default element namespace ''; <f/>", &env).unwrap();
    assert_eq!(shown(&evaluate(&undeclared, None, Vec::new()).unwrap()), "<f/>", "in no namespace");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR3] [XQuery §2.2.3.1,
/// Appendix F] the static errors the analysis raises, each SQLSTATE 10000.
/// An unbound prefix is err:XPST0081, an undefined variable err:XPST0008,
/// an unknown function err:XPST0017, and a pragma unrecognized of no
/// expression err:XQST0079. A pragma unrecognized with one is its
/// expression.
#[test]
fn static_errors() {
    assert_eq!(code_of("q:f()"), "err:XPST0081");
    assert_eq!(code_of("element q:a {}"), "err:XPST0081");
    assert_eq!(code_of("$x"), "err:XPST0008");
    assert_eq!(code_of("fn:nosuch()"), "err:XPST0017");
    assert_eq!(code_of("(# q:p #) {1}"), "err:XPST0081");
    assert_eq!(code_of("(# xs:p #) {}"), "err:XQST0079");
    assert_eq!(run("(# xs:p x #) {1}"), "1");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR3] [XQuery §2.5.4.3,
/// §2.5.4.4, §4.16, §4.11, §4, §3.12.3] the static errors of types,
/// imports, modules and options. A schema element test or a type name of
/// no declaration is err:XPST0008. An import of a namespace no registered
/// schema or module has is err:XQST0059, and a library module as a query
/// err:XPST0003. An option of an unbound prefix is err:XPST0081, and one of
/// another namespace is ignored. A cast to `xs:NOTATION` is err:XPST0080.
/// A call of `xs:NOTATION` is err:XPST0017, as the type has no constructor.
#[test]
fn static_errors_of_types_and_prologs() {
    assert_eq!(code_of("1 instance of schema-element(a)"), "err:XPST0008");
    assert_eq!(code_of("1 instance of element(a, xs:nosuch)"), "err:XPST0008");
    assert_eq!(code_of("import schema 'u'; 1"), "err:XQST0059");
    assert_eq!(code_of("import module 'u'; 1"), "err:XQST0059");
    assert_eq!(code_of("module namespace m = 'u';"), "err:XPST0003");
    assert_eq!(code_of("declare option q:o 'v'; 1"), "err:XPST0081");
    assert_eq!(run("declare option xs:o 'v'; 1"), "1");
    assert_eq!(code_of("1 cast as xs:NOTATION"), "err:XPST0080");
    assert_eq!(code_of("xs:NOTATION('a')"), "err:XPST0017");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR2, GR3] [XQuery §2.5.4.1,
/// §2.5.4.2, §2.5.4.5, §2.5.4.6] the kind tests of attributes and
/// documents. They are attribute() of any name, of a name, of a type its
/// annotation derives from; document-node(element()) of its element;
/// empty-sequence() of no item; a schema attribute test, as no attribute
/// is declared in scope, err:XPST0008.
#[test]
fn kind_tests_of_attributes_and_documents() {
    let a = "<e b='1'/>/@b";
    let tests = format!(
        "{a} instance of attribute(), {a} instance of attribute(b), {a} instance of attribute(c), \
         {a} instance of attribute(*, xdt:untypedAtomic), {a} instance of attribute(b, xs:integer)"
    );
    assert_eq!(run(&tests), "true true false true false");
    let documents = "document { <a/> } instance of document-node(element(a)), document { <a/> } instance of document-node(), \
                     () instance of empty-sequence(), 1 instance of empty-sequence()";
    assert_eq!(run(documents), "true true true false");
    assert_eq!(code_of("1 instance of schema-attribute(a)"), "err:XPST0008");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR3] [XQuery §4.15] a
/// function declaration's parameters have distinct expanded QNames
/// \[err:XQST0039\]. Two written with prefixes bound to one namespace are
/// one name, of a function with a body or an external one. Regression:
/// only names the same as written were refused.
#[test]
fn function_parameters_differ_by_expanded_name() {
    let prolog = "declare namespace p = 'u'; declare namespace q = 'u';";
    assert_eq!(code_of(&format!("{prolog} declare function local:f($p:a, $q:a) {{ 1 }}; 1")), "err:XQST0039");
    assert_eq!(code_of(&format!("{prolog} declare function local:f($p:a, $q:a) external; 1")), "err:XQST0039");
    assert_eq!(run(&format!("{prolog} declare function local:f($p:a, $a) {{ $p:a + $a }}; local:f(1, 2)")), "3");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR3] [XQuery §3.8.1] a for
/// clause's variable and its positional variable have distinct expanded
/// QNames \[err:XQST0089\], two prefixes bound to one namespace naming one.
/// Regression: the positional variable hid the variable instead.
#[test]
fn positional_variables_differ_from_their_variables() {
    assert_eq!(code_of("for $x at $x in ('a', 'b') return $x"), "err:XQST0089");
    assert_eq!(code_of("declare namespace p = 'u'; declare namespace q = 'u'; for $p:x at $q:x in 1 return 1"), "err:XQST0089");
    assert_eq!(run("for $x at $y in ('a', 'b') return $y"), "1 2");
}
