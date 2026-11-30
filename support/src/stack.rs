//! The deepest statements Turborel's limits allow, each a case whose stack
//! is measured (`bin/stack_need.rs`) and which the server's tests run on
//! a thread of the stack every thread is given (RULES.md D1472, R-CF-6).
//! Each case is made on a thread of `MAKE_STACK`, as finding the deepest
//! statement a limit accepts runs deeper ones, and is then run.
//!
//! The cases are the shapes of the parser's limit of nesting, its deepest
//! chain of joins, triggers and procedures nested to their limit, views
//! on views and functions invoking functions to the limit of what a
//! statement expands, the deepest JSON, XML, regular expression and
//! geometry each reader takes, and a recursive query of many iterations.

use std::thread;

use turborel::db::{Database, Session};
use turborel::error::{Code, Result};
use turborel::parser::MAX_NESTING_DEPTH;

/// The stack of the thread a case is made on. Its making runs statements
/// past the limits, refused before they go deep, and the deepest
/// accepted, so it is far more than any case needs.
pub const MAKE_STACK: usize = 512 << 20;

/// The deepest statements of a case, made, to run in turn.
pub struct Deep {
    /// The database they run in.
    pub db: Database,
    /// The user whose session runs them.
    pub user: &'static str,
    /// The statements, each run and its rows read.
    pub statements: Vec<String>,
    /// How the last ends: none if it succeeds, else its error's code.
    pub refused: Option<Code>,
}

/// How a case is made.
#[derive(Clone, Copy)]
enum Make {
    /// The deepest statement of a shape the parser accepts, and one deeper.
    Shape(fn(usize) -> String),
    /// As the function says.
    Made(Maker),
}

/// What makes a case not of a shape.
type Maker = fn() -> Deep;

/// The names of the cases, the shapes' first.
pub fn names() -> Vec<&'static str> {
    makers().into_iter().map(|(name, _)| name).collect()
}

/// Every case, named.
fn makers() -> Vec<(&'static str, Make)> {
    let mut all: Vec<(&'static str, Make)> = SHAPES.iter().map(|&(name, shape)| (name, Make::Shape(shape))).collect();
    let made: [(&'static str, Maker); 11] = [
        ("joins", joins),
        ("triggers", triggers),
        ("procedures", procedures),
        ("views", views),
        ("functions", functions),
        ("function bodies", function_bodies),
        ("json", json),
        ("xml", xml),
        ("regex", regex),
        ("wkt", wkt),
        ("recursive query", recursive),
    ];
    all.extend(made.map(|(name, make)| (name, Make::Made(make))));
    all
}

/// The case `name`, made on a thread of `MAKE_STACK`.
pub fn made(name: &str) -> Deep {
    let (_, make) = makers().into_iter().find(|c| c.0 == name).unwrap_or_else(|| panic!("no case {name}"));
    let maker = thread::Builder::new().name("stack-make".to_owned()).stack_size(MAKE_STACK);
    let making = move || match make {
        Make::Shape(shape) => deepest_shape(shape),
        Make::Made(make) => make(),
    };
    maker.spawn(making).unwrap().join().unwrap()
}

/// Runs the statements of `deep` in a session of its user, each read
/// whole.
///
/// # Errors
///
/// What went otherwise than the case says, told.
pub fn run(deep: &Deep) -> std::result::Result<(), String> {
    let s = deep.db.session(deep.user);
    let Some((last, before)) = deep.statements.split_last() else { return Err("no statement".to_owned()) };
    for sql in before {
        drained(&s, sql).map_err(|e| format!("{e} of {}", shown(sql)))?;
    }
    match (drained(&s, last), deep.refused) {
        (Ok(_), None) => Ok(()),
        (Err(e), Some(code)) if e.code == code => Ok(()),
        (got @ (Ok(_) | Err(_)), want) => Err(format!("{} gave {:?}, not {want:?}", shown(last), got.map_err(|e| e.to_string()))),
    }
}

/// What a query begins with, whose rows a cursor reads, a parenthesis of
/// a query expression's among them.
const QUERIES: [&str; 4] = ["SELECT", "VALUES", "WITH", "("];

/// `sql` run in `s`, and how many rows it gave. A query's rows are read
/// whole through a cursor, and any other statement is run.
fn drained(s: &Session, sql: &str) -> Result<usize> {
    let query = QUERIES.iter().any(|q| sql.starts_with(q));
    if !query {
        return s.run(sql).map(|_| 0);
    }
    let mut cursor = s.open_cursor(sql)?;
    let mut n = 0_usize;
    while cursor.fetch()?.is_some() {
        n = n.saturating_add(1);
    }
    Ok(n)
}

/// The start of `sql`, for a message.
fn shown(sql: &str) -> String {
    sql.chars().take(80).collect()
}

/// A database of schema APP with T, of three rows of ID, and B, of fifty
/// rows of a key, a string and a code.
fn tables() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (ID INTEGER) CREATE TABLE B (K INTEGER, S VARCHAR(20), N CHAR(2))").unwrap();
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (1), (2), (3)").unwrap();
    for k in 0..50_u32 {
        let colour = if k % 5 == 0 { "green" } else { "blue" };
        s.run(&format!("INSERT INTO B VALUES ({k}, 'part {k} {colour}', 'N{}')", k % 10)).unwrap();
    }
    s.commit().unwrap();
    db
}

/// Statement shapes whose syntax tree grows a level for each `n`, by
/// nesting and by chains, as the parser's limit counts them.
type Shape = (&'static str, fn(usize) -> String);

/// The shapes.
const SHAPES: [Shape; 13] = [
    ("value parentheses", |n| format!("SELECT {}ID{} FROM T", "(".repeat(n), ")".repeat(n))),
    ("condition parentheses", |n| format!("SELECT ID FROM T WHERE {}ID = 1{}", "(".repeat(n), ")".repeat(n))),
    ("AND chain", |n| format!("SELECT ID FROM T WHERE ID = 1{}", " AND ID = 1".repeat(n))),
    ("OR chain", |n| format!("SELECT ID FROM T WHERE ID = 2{} OR ID = 1", " OR ID = 2".repeat(n))),
    ("+ chain", |n| format!("SELECT ID{} FROM T", " + 1".repeat(n))),
    ("* chain", |n| format!("SELECT ID{} FROM T", " * 1".repeat(n))),
    ("UNION chain", |n| format!("SELECT ID FROM T{}", " UNION SELECT ID FROM T".repeat(n))),
    ("UNION parentheses", |n| format!("{}SELECT ID FROM T{}", "(".repeat(n), ")".repeat(n))),
    ("EXCEPT chain", |n| format!("SELECT ID FROM T{}", " EXCEPT ALL VALUES 9".repeat(n))),
    ("INTERSECT chain", |n| format!("SELECT ID FROM T{}", " INTERSECT SELECT ID FROM T".repeat(n))),
    ("subquery parentheses", |n| format!("SELECT ID FROM T WHERE ID IN {}SELECT ID FROM T{}", "(".repeat(n), ")".repeat(n))),
    ("FROM list", |n| {
        let tables: Vec<String> = (0..=n).map(|i| format!("T A{i}")).collect();
        format!("SELECT A0.ID FROM {} WHERE A0.ID = 0", tables.join(", "))
    }),
    ("WHERE and HAVING chains", |n| {
        let chain = " AND ID = 1".repeat(n);
        format!("SELECT ID FROM T WHERE ID = 1{chain} GROUP BY ID HAVING ID = 1{chain}")
    }),
];

/// The deepest statement of `shape` the parser accepts, and the shallowest
/// it refuses.
fn deepest_shape(shape: fn(usize) -> String) -> Deep {
    let db = tables();
    let refused = (1..=MAX_NESTING_DEPTH.saturating_add(1)).find(|&n| drained(&db.session("APP"), &shape(n)).is_err()).unwrap();
    Deep { db, user: "APP", statements: vec![shape(refused.saturating_sub(1)), shape(refused)], refused: Some(Code::Unsupported) }
}

/// The deepest chain of joins the parser accepts, each operand's filter
/// reading a column nothing above reads.
fn joins() -> Deep {
    let joined = |n: usize| {
        let (from, on): (Vec<String>, Vec<String>) =
            (1..=n).map(|i| (format!(", B B{i}"), format!(" AND B{i}.K = B0.K AND B{i}.S LIKE '%green%'"))).unzip();
        format!("SELECT B0.N FROM B B0{} WHERE B0.K = 5{}", from.concat(), on.concat())
    };
    let db = tables();
    let deepest = (1..=MAX_NESTING_DEPTH).rev().find(|&n| drained(&db.session("APP"), &joined(n)).is_ok()).unwrap();
    Deep { db, user: "APP", statements: vec![joined(deepest), format!("EXPLAIN {}", joined(deepest))], refused: None }
}

/// A trigger whose action fires it again, past the limit of nesting.
fn triggers() -> Deep {
    let db = tables();
    let s = db.session("APP");
    s.run("CREATE TRIGGER AGAIN AFTER INSERT ON T REFERENCING NEW AS NR FOR EACH ROW WHEN (NR.ID < 1000) INSERT INTO T VALUES (NR.ID + 1)")
        .unwrap();
    s.commit().unwrap();
    Deep { db, user: "APP", statements: vec!["INSERT INTO T VALUES (100)".to_owned()], refused: Some(Code::Unsupported) }
}

/// Procedures calling procedures, past the limit of nesting.
fn procedures() -> Deep {
    let db = tables();
    let s = db.session("APP");
    s.run("CREATE PROCEDURE P0 () MODIFIES SQL DATA INSERT INTO T VALUES (0)").unwrap();
    for k in 1..=CALLED {
        s.run(&format!("CREATE PROCEDURE P{k} () MODIFIES SQL DATA CALL P{}()", k.saturating_sub(1))).unwrap();
    }
    s.commit().unwrap();
    Deep { db, user: "APP", statements: vec![format!("CALL P{CALLED}()")], refused: Some(Code::Unsupported) }
}

/// Procedures one calling the next, more than nest.
const CALLED: usize = 20;

/// Views, each reading the one before within the deepest subqueries a
/// statement holds, as many as a statement expands, the last read.
fn views() -> Deep {
    let db = tables();
    let s = db.session("APP");
    let query = |d: usize, under: &str| format!("SELECT ID FROM T WHERE ID IN {}SELECT ID FROM {under}{}", "(".repeat(d), ")".repeat(d));
    s.run("CREATE VIEW V0 AS SELECT ID FROM T WHERE ID > 0").unwrap();
    let defined = |d: usize| s.run(&format!("CREATE VIEW W{d} AS {}", query(d, "V0")));
    let depth = (1..=MAX_NESTING_DEPTH).rev().find(|&d| defined(d).is_ok()).unwrap();
    let mut made = 0_usize;
    for k in 1..=EXPANDED {
        let under = format!("V{}", k.saturating_sub(1));
        let created = s.run(&format!("CREATE VIEW V{k} AS {}", query(depth, &under)));
        if created.is_err() {
            break;
        }
        made = k;
    }
    s.commit().unwrap();
    Deep { db, user: "APP", statements: vec![format!("SELECT ID FROM V{made}")], refused: None }
}

/// More views or functions than a statement expands, so a case finds the
/// limit.
const EXPANDED: usize = 100;

/// Functions, each invoking the one before, as many as a statement
/// expands, the last invoked.
fn functions() -> Deep {
    deep_functions(|k| format!("F{}(X) + 1", k.saturating_sub(1)))
}

/// Functions each of whose body nests its call of the one before in the
/// deepest parentheses a statement holds, as many as a statement expands.
fn function_bodies() -> Deep {
    let db = tables();
    let s = db.session("APP");
    let body = |d: usize, call: &str| format!("{}{call}{}", "(".repeat(d), ")".repeat(d));
    let defined = |d: usize| s.run(&format!("CREATE FUNCTION G{d} (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN {}", body(d, "G0(X)")));
    s.run("CREATE FUNCTION G0 (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X").unwrap();
    let depth = (1..=MAX_NESTING_DEPTH).rev().find(|&d| defined(d).is_ok()).unwrap();
    deep_functions(move |k| body(depth, &format!("F{}(X)", k.saturating_sub(1))))
}

/// Functions F1 and on, each returning what `body` says of `k` and X, and
/// a statement invoking the last made.
fn deep_functions(body: impl Fn(usize) -> String) -> Deep {
    let db = tables();
    let s = db.session("APP");
    s.run("CREATE FUNCTION F0 (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X + 1").unwrap();
    let mut made = 0_usize;
    for k in 1..=EXPANDED {
        let sql = format!("CREATE FUNCTION F{k} (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN {}", body(k));
        let invoked = s.run(&sql).and_then(|_| drained(&s, &format!("SELECT F{k}(ID) FROM T")));
        if invoked.is_err() {
            break;
        }
        made = k;
    }
    s.commit().unwrap();
    Deep { db, user: "APP", statements: vec![format!("SELECT F{made}(ID) FROM T")], refused: None }
}

/// The deepest JSON array a JSON text holds, and one deeper.
fn json() -> Deep {
    let nested = |n: usize| format!("VALUES JSON_QUERY('{}1{}', 'lax $')", "[".repeat(n), "]".repeat(n));
    found(nested, DEEP_TEXT)
}

/// The deepest XML document XMLPARSE takes, and one deeper.
fn xml() -> Deep {
    let nested = |n: usize| format!("VALUES XMLPARSE(DOCUMENT '{}{}' STRIP WHITESPACE)", "<a>".repeat(n), "</a>".repeat(n));
    found(nested, DEEP_TEXT)
}

/// The deepest regular expression LIKE_REGEX takes, and one deeper.
fn regex() -> Deep {
    let nested = |n: usize| format!("SELECT ID FROM T WHERE 'a' LIKE_REGEX '{}a{}'", "(".repeat(n), ")".repeat(n));
    found(nested, DEEP_TEXT)
}

/// The deepest geometry collection a WKT text holds, and one deeper.
fn wkt() -> Deep {
    let nested = |n: usize| format!("VALUES ST_GEOMFROMTEXT('{}POINT EMPTY{}')", "GEOMETRYCOLLECTION (".repeat(n), ")".repeat(n));
    found(nested, DEEP_TEXT)
}

/// A nesting past every reader's limit of nesting, which `found` looks
/// within.
const DEEP_TEXT: usize = 20_000;

/// The deepest statement of `nested` that runs, of `n` at most `most`, and
/// the shallowest that fails, as a reader refuses it.
fn found(nested: impl Fn(usize) -> String, most: usize) -> Deep {
    let db = tables();
    let s = db.session("APP");
    let (mut ok, mut failed) = (0_usize, most);
    let shallow = drained(&s, &nested(most));
    if shallow.is_ok() {
        return Deep { db, user: "APP", statements: vec![nested(most)], refused: None };
    }
    while failed.saturating_sub(ok) > 1 {
        let mid = ok.saturating_add(failed.saturating_sub(ok).checked_div(2).unwrap_or(0));
        let ran = drained(&s, &nested(mid));
        if ran.is_ok() { ok = mid } else { failed = mid }
    }
    let code = drained(&s, &nested(failed)).unwrap_err().code;
    drop(s);
    Deep { db, user: "APP", statements: vec![nested(ok), nested(failed)], refused: Some(code) }
}

/// A recursive query of a hundred thousand iterations, which is a loop.
fn recursive() -> Deep {
    let sql = "WITH RECURSIVE R (N) AS (VALUES (1) UNION ALL SELECT N + 1 FROM R WHERE N < 100000) SELECT COUNT(*) FROM R";
    Deep { db: tables(), user: "APP", statements: vec![sql.to_owned()], refused: None }
}
