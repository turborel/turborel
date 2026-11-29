//! Tests of constructors [XQuery §3.7].

use super::super::super::testing::{code_of, run};

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR2] [XQuery §3.7.1,
/// §3.7.1.3] a direct element of attributes and content. Enclosed atomic
/// values are a text a space apart, adjacent text is one, nodes are copied,
/// a document node gives its children, and attributes of the content come
/// before the rest. The white space of an `xml:id`, tabs and line ends
/// too, collapses to single spaces.
#[test]
fn direct_elements() {
    assert_eq!(run("<a>{1, 2, 3}</a>"), "<a>1 2 3</a>");
    assert_eq!(run("<c>{1}{2}{3}</c>, <b>{1, '2', '3'}</b>"), "<c>123</c><b>1 2 3</b>");
    assert_eq!(run("<fact>I saw <howmany>{5 + 3}</howmany> cats.</fact>"), "<fact>I saw <howmany>8</howmany> cats.</fact>");
    assert_eq!(run("<chapter ref='[{1, 5 to 7, 9}]'/>"), "<chapter ref=\"[1 5 6 7 9]\"/>");
    assert_eq!(run("<a>{attribute b {1}, 'x'}</a>, <a>{<b x='1'/>/@x}</a>"), "<a b=\"1\">x</a><a x=\"1\"/>");
    assert_eq!(run("<a>{document {<b/>, 'c'}}</a>"), "<a><b/>c</a>");
    assert_eq!(run("let $b := <b><c/></b> return (<a>{$b}</a>/b is $b, count(<a>{$b}</a>/b/c))"), "false 1");
    assert_eq!(run("<a x=' y\tz'/>/@x/string()"), " y z");
    assert_eq!(run("<a xml:id=' p  q '/>/@xml:id/string()"), "p q");
    assert_eq!(run("<a xml:id='{\"p\t\nq \"}'/>/@xml:id/string()"), "p q");
    assert_eq!(run("string(attribute xml:id {'\tp\r q'})"), "p q");
    assert_eq!(code_of("<a>{'x', attribute b {1}}</a>"), "err:XQTY0024");
    assert_eq!(code_of("<a b='1'>{attribute b {2}}</a>"), "err:XQDY0025");
    assert_eq!(code_of("<a p:b='1' q:b='2' xmlns:p='u' xmlns:q='u'/>"), "err:XQST0040");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR2] [XQuery §3.7.1.4,
/// §4.3] boundary whitespace is stripped by the default policy and kept by
/// `preserve`; whitespace a reference or an enclosed expression makes is
/// kept by either.
#[test]
fn boundary_whitespace() {
    assert_eq!(run("<a>  {'abc'}  </a>"), "<a>abc</a>");
    assert_eq!(run("declare boundary-space preserve; <a>  {'abc'}  </a>"), "<a>  abc  </a>");
    assert_eq!(run("<a> z {'abc'}</a>, <a>&#x20;{'abc'}</a>, <a>{'  '}</a>"), "<a> z abc</a><a> abc</a><a>  </a>");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR2] [XQuery §3.7.1.2,
/// §3.7.4] namespace declaration attributes bind prefixes in the static
/// context and on the element; a name's namespace is bound on the element
/// that needs it, the prolog's prefix used; an element in no namespace
/// within a default namespace undeclares it.
#[test]
fn namespaces_of_constructed_elements() {
    assert_eq!(run("<a xmlns='u'><b/></a>"), "<a xmlns=\"u\"><b/></a>");
    assert_eq!(run("declare namespace p = 'u'; <p:a/>"), "<p:a xmlns:p=\"u\"/>");
    assert_eq!(
        run("declare namespace p = 'u'; <p:a q:b='1' xmlns:q='v' xmlns:r='w'/>"),
        "<p:a xmlns:q=\"v\" xmlns:r=\"w\" xmlns:p=\"u\" q:b=\"1\"/>"
    );
    assert_eq!(run("<a xmlns='u'>{element b {}}</a>"), "<a xmlns=\"u\"><b/></a>");
    assert_eq!(run("<a xmlns='u'><b xmlns=''/></a>"), "<a xmlns=\"u\"><b xmlns=\"\"/></a>");
    assert_eq!(run("<a xmlns='u'>{<b xmlns=''/>}</a>"), "<a xmlns=\"u\"><b xmlns=\"\"/></a>");
    assert_eq!(code_of("<p:a/>"), "err:XPST0008");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR2] [XQuery §3.7.3] the
/// computed constructors: an element's name fixed or of a string,
/// resolved in the static context \[err:XQDY0074\]; an attribute named
/// xmlns err:XQDY0044; text of no value no node; a comment of two
/// hyphens err:XQDY0072; a processing instruction named xml
/// err:XQDY0064, holding '?>' err:XQDY0026, of no NCName err:XQDY0041.
#[test]
fn computed_constructors() {
    assert_eq!(run("element a { attribute b { 1 + 1 }, element c { 'd' } }"), "<a b=\"2\"><c>d</c></a>");
    assert_eq!(run("element { concat('x', 'y') } { 1 }"), "<xy>1</xy>");
    assert_eq!(run("text { 'a', 'b' }, count(text { () }), comment { 'c' }, processing-instruction p { '  q' }"), "a b0<!--c--><?p q?>");
    assert_eq!(run("document { <a/>, 'b' }"), "<a/>b");
    assert_eq!(run("<!--x-->, <?p q?>"), "<!--x--><?p q?>");
    assert_eq!(code_of("element { 'p:a' } {}"), "err:XQDY0074");
    assert_eq!(code_of("element { 1, 2 } {}"), "err:XPTY0004");
    assert_eq!(code_of("attribute xmlns { 1 }"), "err:XQDY0044");
    assert_eq!(code_of("comment { 'a--b' }"), "err:XQDY0072");
    assert_eq!(code_of("processing-instruction { 'XmL' } {}"), "err:XQDY0064");
    assert_eq!(code_of("processing-instruction p { '?>' }"), "err:XQDY0026");
    assert_eq!(code_of("processing-instruction { '1a' } {}"), "err:XQDY0041");
    assert_eq!(code_of("document { attribute a {1} }"), "err:XPTY0004");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR2, GR3] [XQuery
/// §3.7.3.5] a computed processing instruction's name expression is, atomized,
/// one value of `xs:NCName`, `xs:string` or `xdt:untypedAtomic`
/// \[err:XPTY0004\], cast to `xs:NCName` \[err:XQDY0041\]. Regression: a
/// number or two strings was err:XQDY0041.
#[test]
fn computed_pi_targets_are_typed() {
    assert_eq!(run("processing-instruction { <x> p </x> } { 'q' }, processing-instruction { xs:NCName('r') } { 's' }"), "<?p q?><?r s?>");
    assert_eq!(code_of("processing-instruction { 1 } { 'q' }"), "err:XPTY0004");
    assert_eq!(code_of("processing-instruction { 'a', 'b' } { 'q' }"), "err:XPTY0004");
    assert_eq!(code_of("processing-instruction { () } { 'q' }"), "err:XPTY0004");
    assert_eq!(code_of("processing-instruction { 'a b' } { 'q' }"), "err:XQDY0041");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR2] [XQuery §3.7.1.3,
/// §4.6, §4.9] construction mode strip makes no copied attribute an ID
/// but xml:id; copy-namespaces no-preserve keeps the bindings a copied
/// element's names use.
#[test]
fn construction_and_copy_namespaces_modes() {
    let copy = "<x xmlns:p='u' xmlns:q='v'><p:y/></x>/*";
    assert_eq!(run(&format!("<a>{{{copy}}}</a>")), "<a><p:y xmlns:p=\"u\" xmlns:q=\"v\"/></a>");
    assert_eq!(run(&format!("declare copy-namespaces no-preserve, inherit; <a>{{{copy}}}</a>")), "<a><p:y xmlns:p=\"u\"/></a>");
    assert_eq!(run("declare construction strip; count(<a>{<b/>}</a>/b)"), "1");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR3] [XQuery §3.13] a
/// validate expression, strict, of no element declared in scope
/// err:XQDY0084; its operand not one document or element node
/// err:XQTY0030; a document of two elements err:XQDY0061. Lax, of no
/// element declared, a new node annotated `xs:anyType`, its children too
/// and its attributes `xdt:untypedAtomic` [XQuery §3.13 Note]; the same
/// errors of an operand not one document or element node.
#[test]
fn validate() {
    assert_eq!(code_of("validate { <a/> }"), "err:XQDY0084");
    assert_eq!(code_of("validate strict { document { <a/> } }"), "err:XQDY0084");
    assert_eq!(code_of("validate { 1 }"), "err:XQTY0030");
    assert_eq!(code_of("validate { document { <a/>, <b/> } }"), "err:XQDY0061");
    assert_eq!(code_of("validate { text {'a'} }"), "err:XQTY0030");
    assert_eq!(run("validate lax { <a b='1'><c>2</c></a> }"), "<a b=\"1\"><c>2</c></a>");
    assert_eq!(run("validate lax { <a/> } instance of element(a, xs:anyType)"), "true");
    assert_eq!(run("validate lax { <a/> } instance of element(a, xdt:untyped)"), "false");
    assert_eq!(run("let $a := <a/> return validate lax { $a } is $a"), "false");
    assert_eq!(run("data((validate lax { <a><c>2</c></a> })/c) instance of xdt:untypedAtomic"), "true");
    assert_eq!(run("data((validate lax { <a b='1'/> })/@b) instance of xdt:untypedAtomic"), "true");
    assert_eq!(run("validate lax { document { <a/> } } instance of document-node(element(a))"), "true");
    assert_eq!(code_of("validate lax { (<a/>, <b/>) }"), "err:XQTY0030");
    assert_eq!(code_of("validate lax { document { <a/>, <b/> } }"), "err:XQDY0061");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR2, GR3] [XQuery §3.7.3.1,
/// §3.7.3.2, §3.7.3.5, §3.7.4] computed names: an attribute's of a prefix
/// in its namespace, unprefixed in none; an attribute or processing
/// instruction of no content empty; a name of a number err:XPTY0004; a
/// copied attribute whose prefix the element binds to another namespace
/// given a prefix made anew; a reference in an attribute's value and a
/// namespace declaration's URI; a name of an `xs:QName` its own expanded
/// QName, an attribute's in a namespace of no prefix given one made.
#[test]
fn computed_names_and_prefixes() {
    let p = "declare namespace p = \"urn:p\";";
    let attributes = format!("{p} <e>{{attribute {{'p:a'}} {{'1'}}, attribute {{'b'}} {{}}}}</e>");
    assert_eq!(run(&attributes), "<e xmlns:p=\"urn:p\" p:a=\"1\" b=\"\"/>");
    assert_eq!(run("<e>{processing-instruction {'t'} {}}</e>"), "<e><?t?></e>");
    assert_eq!(code_of("element {1} {}"), "err:XPTY0004");
    let copied = "<p:e xmlns:p=\"urn:2\">{<x xmlns:p=\"urn:1\" p:a=\"1\"/>/@*}</p:e>";
    assert_eq!(run(copied), "<p:e xmlns:p=\"urn:2\" xmlns:p1=\"urn:1\" p1:a=\"1\"/>");
    let taken = "<p:e xmlns:p=\"urn:2\" xmlns:p1=\"urn:3\">{<x xmlns:p=\"urn:1\" p:a=\"1\"/>/@*}</p:e>";
    assert_eq!(run(taken), "<p:e xmlns:p=\"urn:2\" xmlns:p1=\"urn:3\" xmlns:p2=\"urn:1\" p2:a=\"1\"/>");
    assert_eq!(run("<a/> instance of element(*), <a/> instance of element(*, xs:anyType)"), "true true");
    let qnames = "<e>{attribute {QName('urn:y', 'a')} {'1'}}</e>, element {QName('urn:q', 'p:f')} {}";
    assert_eq!(run(qnames), "<e xmlns:ns1=\"urn:y\" ns1:a=\"1\"/><p:f xmlns:p=\"urn:q\"/>");
    assert_eq!(run("<a b=\"x&amp;y\" xmlns:q=\"urn:&amp;\"/>/@b/string()"), "x&amp;y", "serialized");
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.18 GR2] [XQuery §3.7.1.3,
/// §3.7.3.1, §4.6, Appendix C.1] the type annotation of a constructed
/// element by the construction mode: preserve, the default, `xs:anyType`,
/// a copied element keeping its own; strip `xdt:untyped`, every copied
/// element too; a direct and a computed constructor alike; an element of
/// either typed value its string value, untyped.
#[test]
fn construction_modes_annotate_elements() {
    let untyped = "instance of element(*, xdt:untyped)";
    let any = "instance of element(*, xs:anyType)";
    assert_eq!(run(&format!("<a/> {untyped}, element b {{}} {untyped}, <a/> {any}")), "false false true");
    assert_eq!(run(&format!("declare construction strip; <a/> {untyped}, element b {{}} {untyped}")), "true true");
    let copied = "declare variable $s := document { <s><t/></s> }; ";
    assert_eq!(run(&format!("{copied}<a>{{$s/s}}</a>/s {untyped}")), "false");
    assert_eq!(run(&format!("declare construction strip; {copied}<a>{{$s/s}}</a>/s {untyped}")), "true");
    let kept = "declare construction preserve; declare variable $u := <u/>; ";
    assert_eq!(run(&format!("{kept}<a>{{$u}}</a>/u {any}, <a>{{$u}}</a>/u {untyped}")), "true false");
    let switched = "typeswitch (<a>1</a>) case element(*, xdt:untyped) return 'untyped' case element(*, xs:anyType) return 'any' default return 'none'";
    assert_eq!(run(switched), "any");
    assert_eq!(run(&format!("declare construction strip; {switched}")), "untyped");
    assert_eq!(run("data(<a>1</a>) instance of xdt:untypedAtomic, data(<a b='2'/>/@b) instance of xdt:untypedAtomic"), "true true");
}
