//! Unit tests of the functions the binder made for one call, each written
//! as what made it and made again alike, with the clauses, namespaces,
//! instant and time zone its meaning depends on; of what keeps its part
//! home, each condition shown to decide it; and of malformed bytes, a
//! member declining them (RULES.md D1509, R-TEST-1, R-TEST-2, R-TEST-8).

use super::super::plan::{Reading, Writer};
use super::{Put, carried, put_i16, put_i64};
use crate::bytes::Reader;
use crate::db::{Database, Session};
use crate::error::{Code, Result};
use crate::exec::{Db, NoSubqueries};
use crate::functions::{PerCall, ScalarRef};
use crate::logical::Expr;
use crate::physical::{PhysicalPlanner, Plan};
use crate::value::Value;
use crate::value::xml::XmlValue;

/// Schema A of a table T of a key, a JSON text and an XML document.
fn database() -> (Database, Session) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, J VARCHAR(100), X XML(DOCUMENT))").unwrap();
    let a = db.session("A");
    (db, a)
}

/// The first function made for a call that `e` calls, of it or of what
/// it is made of.
fn per_call_in(e: &Expr) -> Option<ScalarRef> {
    if let Expr::Call(f, _) = e
        && f.0.per_call().is_some()
    {
        return Some(f.clone());
    }
    let mut found = None;
    e.for_each_child(&mut |x| found = found.take().or_else(|| per_call_in(x)));
    found
}

/// The state `sql` was planned in by `a`, and the first function made for
/// a call its projection calls.
fn called(a: &Session, sql: &str) -> (Db, ScalarRef) {
    let (st, optimized) = a.optimized(sql).unwrap();
    let plan = PhysicalPlanner::new(&st).plan(&optimized);
    let Plan::Project { exprs, .. } = &plan else { panic!("{sql}: {plan:?}") };
    let f = exprs.iter().find_map(per_call_in).unwrap_or_else(|| panic!("{sql}: {exprs:?}"));
    (Db::of(&st), f)
}

/// The bytes `f` is written as, none if it keeps its part home.
fn sent(db: &Db, f: &ScalarRef) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    Writer::new(db, &mut out).function(f)?;
    Some(out)
}

/// The function a member makes of `bytes`.
fn made(db: &Db, bytes: &[u8]) -> Result<ScalarRef> {
    Reading::new(db, &[]).function(&mut Reader::new(bytes, "a call"))
}

/// The value `f` gives of `args`, or the error's SQLSTATE.
fn value(f: &ScalarRef, args: &[Value]) -> std::result::Result<String, String> {
    f.0.call_in_statement(args, &NoSubqueries).map(|v| format!("{v:?}")).map_err(|e| e.sqlstate().as_str().to_owned())
}

/// Asserts that the function `sql`'s projection calls is written, made
/// again of its bytes with the same name, and gives what it gives of each
/// of `args`.
fn alike(a: &Session, sql: &str, args: &[Vec<Value>]) {
    let (db, f) = called(a, sql);
    let bytes = sent(&db, &f).unwrap_or_else(|| panic!("{sql}: {} goes", f.0.name()));
    let again = made(&db, &bytes).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    assert_eq!(again.0.name(), f.0.name(), "{sql}");
    for given in args {
        assert_eq!(value(&again, given), value(&f, given), "{sql}: {given:?}");
    }
}

/// A JSON text.
fn text(t: &str) -> Value {
    Value::Char(t.into())
}

/// An XML document.
fn xml(t: &str) -> Value {
    Value::Xml(XmlValue::serialized(t))
}

/// Verifies: [DESIGN] RULES.md D1509. JSON_EXISTS, JSON_VALUE and
/// JSON_QUERY, each of its clauses and PASSING arguments, are made again
/// alike. A path's datetime() reads a text of no time zone in the session's,
/// which the member's has not, so a member makes it in the asking
/// session's displacement.
#[test]
fn json_calls_are_made_again_alike() {
    let (_db, a) = database();
    a.run("SET TIME ZONE INTERVAL '02:00' HOUR TO MINUTE").unwrap();
    let docs: Vec<Vec<Value>> = [r#"{"a":[1,2],"t":"2024-01-02 03:04:05","u":"2024-01-02 02:00:00+00:00"}"#, r#"{"a":"x"}"#, "{ not json"]
        .iter()
        .map(|d| vec![text(d)])
        .collect();
    for sql in [
        "SELECT JSON_EXISTS(J, 'lax $.a ? (@ > 1)') FROM T",
        "SELECT JSON_EXISTS(J, 'strict $.a[5]' TRUE ON ERROR) FROM T",
        "SELECT JSON_EXISTS(J, 'lax $ ? (@.t.datetime() < @.u.datetime())') FROM T",
        "SELECT JSON_VALUE(J, 'lax $.a[0]' RETURNING INTEGER NULL ON EMPTY ERROR ON ERROR) FROM T",
        "SELECT JSON_QUERY(J, 'lax $.a' WITH CONDITIONAL WRAPPER EMPTY ARRAY ON EMPTY EMPTY OBJECT ON ERROR) FROM T",
    ] {
        alike(&a, sql, &docs);
    }
    let (db, f) = called(&a, "SELECT JSON_EXISTS(J, 'lax $ ? (@.t.datetime() < @.u.datetime())') FROM T");
    let again = made(&db, &sent(&db, &f).unwrap()).unwrap();
    let Some(PerCall::Json(call)) = again.0.per_call() else { panic!("{}", again.0.name()) };
    assert_eq!(call.made_of().1.zone, 120, "made in the asking session's displacement");
    let passing = "SELECT JSON_EXISTS(J, 'lax $.a ? (@ == $v)' PASSING J FORMAT JSON AS \"v\") FROM T";
    alike(&a, passing, &[vec![text(r#"{"a":1}"#), text("1")], vec![text(r#"{"a":1}"#), text("2")]]);
}

/// Verifies: [DESIGN] RULES.md D1509. XMLEXISTS and XMLQUERY are made
/// again alike: of their variables, of the namespaces and default
/// namespace in scope, and at the statement's current dateTime in its
/// implicit timezone, the asking session's.
#[test]
fn xml_calls_are_made_again_alike() {
    let (_db, a) = database();
    a.run("SET TIME ZONE INTERVAL '02:00' HOUR TO MINUTE").unwrap();
    let docs = [vec![xml("<o><a n=\"1\"/></o>")], vec![xml("<o xmlns=\"urn:p\"><a n=\"2\"/></o>")], vec![xml("<b/>")]];
    alike(&a, "SELECT XMLEXISTS('//a[@n = \"1\"]' PASSING BY REF X) FROM T", &docs);
    alike(&a, "SELECT XMLEXISTS('string(implicit-timezone()) eq \"PT2H\"' PASSING BY REF X) FROM T", &docs);
    let (zoned_db, zoned) = called(&a, "SELECT XMLEXISTS('string(implicit-timezone()) eq \"PT2H\"' PASSING BY REF X) FROM T");
    let zoned_again = made(&zoned_db, &sent(&zoned_db, &zoned).unwrap()).unwrap();
    assert_eq!(value(&zoned_again, &docs[2]), Ok("Bool(true)".to_owned()), "the asking session's timezone");
    let query = "SELECT XMLQUERY('//a/@n' PASSING BY REF X RETURNING SEQUENCE BY REF NULL ON EMPTY) FROM T";
    alike(&a, query, &docs);
    let named = "SELECT XMLELEMENT(NAME \"r\", XMLNAMESPACES('urn:p' AS \"p\"), XMLQUERY('count(//p:a)' PASSING BY REF X RETURNING SEQUENCE BY VALUE NULL ON EMPTY)) FROM T";
    alike(&a, named, &docs);
    let default = "SELECT XMLELEMENT(NAME \"r\", XMLNAMESPACES(DEFAULT 'urn:p'), XMLQUERY('count(//a)' PASSING BY REF X RETURNING SEQUENCE BY VALUE NULL ON EMPTY)) FROM T";
    alike(&a, default, &docs);
    let (db, f) = called(&a, default);
    let again = made(&db, &sent(&db, &f).unwrap()).unwrap();
    let Some(PerCall::XmlQuery(q)) = again.0.per_call() else { panic!("{}", again.0.name()) };
    let source = q.evaluation.source.as_deref().unwrap();
    assert_eq!(source.default_element.as_deref(), Some("urn:p"));
    assert_eq!(q.evaluation.timezone, 120);
    let variable = "SELECT XMLEXISTS('//a[@n = $n]' PASSING BY REF X, J AS \"n\") FROM T";
    alike(&a, variable, &[vec![xml("<a n=\"1\"/>"), xml("1")], vec![xml("<a n=\"1\"/>"), xml("2")]]);
}

/// Verifies: [DESIGN] RULES.md D1509, R-TEST-8. MC/DC of whether a query
/// goes, `!static_typing && !validates && imports none && modules none &&
/// built-in functions alone`. With the others so, each condition alone
/// keeps its part home: a query statically typed, one validating, one
/// importing a schema, one importing a module, and any of a library where
/// a function was registered.
#[test]
fn what_a_query_reads_beside_its_text_keeps_its_part_home() {
    let (db, a) = database();
    a.run("CREATE XQUERY MODULE M AS 'module namespace m = ''urn:m''; declare function m:one() { 1 };'").unwrap();
    a.commit().unwrap();
    let goes = |s: &Session, q: &str| {
        let (st, f) = called(s, &format!("SELECT XMLEXISTS('{}' PASSING BY REF X) FROM T", q.replace('\'', "''")));
        sent(&st, &f).is_some()
    };
    assert!(goes(&a, "//a"), "a query of its text alone");
    assert!(!goes(&a, "(validate lax { . })//a"), "a query validating");
    assert!(!goes(&a, "import schema \"http://www.w3.org/2001/XMLSchema\"; //a"), "a query importing a schema");
    assert!(!goes(&a, "import module namespace m = \"urn:m\"; m:one() eq 1"), "a query importing a module");
    let typed = db.session("A");
    typed.run("SET XQUERY.STATIC_TYPING = 'ON'").unwrap();
    assert!(!goes(&typed, "//a"), "a query statically typed");
    let (st, f) = called(&a, "SELECT XMLEXISTS('//a' PASSING BY REF X) FROM T");
    let Some(PerCall::XmlExists(evaluation)) = f.0.per_call() else { panic!("{}", f.0.name()) };
    let source = evaluation.source.as_deref().unwrap();
    assert!(carried(source, &evaluation.query, true) && !carried(source, &evaluation.query, false), "a function registered beside them");
    assert!(sent(&st, &f).is_some());
}

/// Bytes of a function made for a call: its name of no characters, then
/// `rest`.
fn bytes(rest: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::new();
    out.put_str("");
    rest(&mut out);
    out
}

/// The bytes of an XMLEXISTS of `query`, its context item passed, of no
/// namespace and no variable, at 0001-01-01 in UTC.
fn exists_of(query: &str) -> Vec<u8> {
    bytes(|out| {
        out.put_u8(1);
        out.put_str(query);
        out.put_u32(0);
        out.put_u8(0);
        out.put_u32(0);
        out.put_u8(1);
        out.put_u8(1);
        put_i64(out, 0);
        put_i64(out, 0);
        out.put_u8(0);
        put_i16(out, 0);
    })
}

/// Verifies: [DESIGN] RULES.md D1509, D1519, R-TEST-2. A member declines
/// bytes it cannot make a function of: a tag no kind has, an operator, a
/// behaviour or a flag of no tag, bytes cut short, a path that does not
/// parse, a query that does not compile, and a query reading what a part
/// does not carry, a schema imported. Bytes made as written are made.
#[test]
fn a_member_declines_a_call_it_cannot_make() {
    let (_db, a) = database();
    let (st, _) = called(&a, "SELECT JSON_EXISTS(J, 'lax $.a') FROM T");
    let json = |path: &str, operation: &[u8]| {
        bytes(|out| {
            out.put_u8(0);
            out.put_str(path);
            put_i64(out, 0);
            put_i16(out, 0);
            out.put_u32(0);
            out.extend_from_slice(operation);
        })
    };
    assert!(made(&st, &json("lax $.a", &[0, 1])).is_ok(), "JSON_EXISTS FALSE ON ERROR");
    assert!(made(&st, &exists_of("//a")).is_ok(), "XMLEXISTS of //a");
    for (bad, code, why) in [
        (bytes(|out| out.put_u8(9)), Code::Corrupt, "a kind of no tag"),
        (json("lax $.a", &[7]), Code::Corrupt, "an operator of no tag"),
        (json("lax $.a", &[0, 4]), Code::Corrupt, "an ON ERROR of no tag"),
        (json("lax $.a", &[0]), Code::Corrupt, "cut short"),
        (json("lax $..", &[0, 1]), Code::Syntax, "a path that does not parse"),
        (json("lax $ ? (@ == $v)", &[0, 1]), Code::SyntaxRule, "a path of a variable not passed"),
        (exists_of("//a["), Code::Data, "a query that does not compile"),
        (exists_of("import schema \"http://www.w3.org/2001/XMLSchema\"; 1"), Code::Data, "a query importing a schema"),
    ] {
        assert_eq!(made(&st, &bad).err().map(|e| e.code), Some(code), "{why}");
    }
    let mut flagged = exists_of("//a");
    let context = flagged.iter().rposition(|&b| b == 1);
    if let Some(b) = context.and_then(|at| flagged.get_mut(at)) {
        *b = 2;
    }
    assert_eq!(made(&st, &flagged).err().map(|e| e.code), Some(Code::Corrupt), "a flag of 2");
}
