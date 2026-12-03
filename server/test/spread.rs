//! A query's parallel parts spread over the members of its replica group
//! (RULES.md D1511 to D1519). Each part read on one node and spread over
//! the other two gives the same rows, of the row store and the column
//! store, of an index's range and of every operator ending a part, on the
//! primary and on a backup, and EXPLAIN ANALYZE shows members gave
//! morsels. A user who may read a table only through a view has the
//! members decline its part, read here with the same rows. The faults of
//! members, stopped or cut off as parts run, are in `spread/faults.rs`, and
//! the progress members tell in `spread/progressed.rs`. On
//! the settings' defaults no part spreads.

mod behind;
mod faults;
pub(crate) mod group;
pub(crate) mod indexes;
mod lateral;
mod padded;
mod progressed;
mod single;
mod stated;

use turborel::db::{Database, Direct};
use turborel::error::Code;
use turborel::value::Value;
use turborel_test_support::database::rows;

use self::group::Group;
use crate::replication::eventually;

/// The rows of each table.
const ROWS: usize = 3_000;

/// The rows of L, each a large object of 6,000 characters.
const LOBS: usize = 300;

/// Whether `sql`, read as Y on `db`, comes to give the one row `want`.
/// Each try takes a session of its own, since a database opened again in
/// place refuses every session begun before (RULES.md D1413).
pub(crate) fn caught_up(db: &Database, sql: &str, want: &str) -> bool {
    eventually(|| rows(&db.session("Y"), sql) == Ok(vec![want.to_owned()]))
}

/// What `sql` gives read as Y on `db` now, for a failure's message.
pub(crate) fn now(db: &Database, sql: &str) -> Result<Vec<String>, Code> {
    rows(&db.session("Y"), sql)
}

/// What a session reading in parts of few morsels sets, so even a small
/// table is read in many morsels on two threads, its links counted as
/// costing nothing, so its parts spread. Each member is asked for two
/// threads, so what spreads does not turn on the threads a member's
/// machine has, which it states as its link opens (RULES.md D1518).
pub(crate) const PARTS: [&str; 5] = [
    "SET EXECUTOR.MORSEL_ROWS = 64",
    "SET EXECUTOR.PARALLEL_MIN_ROWS = 0",
    "SET EXECUTOR.DEGREE = 2",
    "SET EXECUTOR.SPREAD_MORSEL_COST = 0",
    "SET EXECUTOR.SPREAD_WORKERS = 2",
];

/// The queries compared, one of each kind of part.
const QUERIES: [&str; 10] = [
    "SELECT K, T FROM L WHERE MOD(K, 3) = 0 ORDER BY K",
    "SELECT K, G, V FROM R WHERE V < 300 ORDER BY K",
    "SELECT G, COUNT(*), SUM(V) FROM R WHERE V < 900 GROUP BY G ORDER BY G",
    "SELECT G, COUNT(*), MAX(V) FROM C WHERE V < 900 GROUP BY G",
    "SELECT K, V FROM R WHERE G BETWEEN 3 AND 5 AND V < 2000 ORDER BY K",
    "SELECT R.G, COUNT(*) FROM R JOIN C ON R.K = C.K WHERE R.V < 600 GROUP BY R.G ORDER BY R.G",
    "SELECT K, SUM(V) OVER (PARTITION BY G ORDER BY K) FROM C WHERE V < 400 ORDER BY K",
    "SELECT DISTINCT G FROM C WHERE V < 100",
    "SELECT COUNT(*), SUM(K) FROM (SELECT K FROM R WHERE V < 200 UNION ALL SELECT K FROM C WHERE V < 300) X",
    "SELECT K FROM R WHERE V < 500 EXCEPT SELECT K FROM C WHERE V < 250 ORDER BY K",
];

/// A session of `user` on `db` reading in parts, spread over at most
/// `members` other members.
pub(crate) fn reader(db: &Database, user: &str, members: usize) -> turborel::db::Session {
    let s = db.session(user);
    for set in PARTS {
        s.run(set).unwrap();
    }
    s.run(&format!("SET EXECUTOR.SPREAD_MEMBERS = {members}")).unwrap();
    s
}

/// Makes the owner and the tables of user Y, R in the row store with an
/// index on G and C in the column store, of `ROWS` rows each, and L of
/// `LOBS` large objects, on the
/// primary of `group`, and waits for every member to hold them.
fn made(group: &Group) {
    group.on_primary(|db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            Group::user(db, "OWNER")?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        Group::begun(db)?;
        let tables = "CREATE SCHEMA AUTHORIZATION Y \
            CREATE TABLE R (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, V INTEGER) \
            CREATE TABLE C (K INTEGER NOT NULL, G INTEGER, V INTEGER) USING columnstore \
            CREATE TABLE L (K INTEGER NOT NULL PRIMARY KEY, T CLOB(1M))";
        db.schema(tables).map_err(|e| e.code)?;
        let s = db.session("Y");
        s.run("CREATE INDEX RG ON R (G)").map_err(|e| e.code)?;
        for first in (0..ROWS).step_by(500) {
            let values: Vec<String> = (first..first + 500).map(|k| format!("({k}, {}, {})", k % 11, (k * 37) % ROWS)).collect();
            for table in ["R", "C"] {
                s.run(&format!("INSERT INTO {table} VALUES {}", values.join(", "))).map_err(|e| e.code)?;
            }
        }
        for first in (0..LOBS).step_by(50) {
            let values: Vec<String> = (first..first + 50).map(|k| format!("({k}, '{k}-{}')", "x".repeat(6_000))).collect();
            s.run(&format!("INSERT INTO L VALUES {}", values.join(", "))).map_err(|e| e.code)?;
        }
        s.commit().map_err(|e| e.code)
    });
    let count = format!("{ROWS}");
    for node in &group.nodes {
        let sql = "SELECT COUNT(*) FROM C";
        assert!(caught_up(&node.db, sql, &count), "{:?}\n{:?}", now(&node.db, sql), node.kept.all());
    }
}

/// The lines EXPLAIN ANALYZE of `sql` in `s` gives, a direct statement as
/// a client sends it, or its error.
fn explained(s: &turborel::db::Session, sql: &str) -> Result<String, Code> {
    shown(s, &format!("EXPLAIN ANALYZE {sql}"))
}

/// The lines the EXPLAIN `explain` gives in `s`, run as a direct statement.
pub(crate) fn shown(s: &turborel::db::Session, explain: &str) -> Result<String, Code> {
    let text = match s.direct(explain).map_err(|e| e.code)? {
        Direct::Rows(mut c) => {
            let mut lines = Vec::new();
            while let Some(r) = c.fetch().map_err(|e| e.code)? {
                lines.push(r.iter().map(ToString::to_string).collect::<String>());
            }
            lines.join("\n")
        }
        Direct::Done(done) => format!("SQLCODE {}", done.sqlcode()),
    };
    drop(s.rollback());
    Ok(text)
}

/// The rows of `sql` in `s`, sorted, as a query with no ORDER BY gives
/// them in any order. A large object is shown by its text, whether it is
/// held whole, as one a member sent is, or read from its table.
pub(crate) fn ordered(s: &turborel::db::Session, sql: &str) -> Vec<String> {
    let shown = |v: &Value| match v {
        Value::Lob(l) => String::from_utf8(l.bounded(u64::MAX).unwrap().unwrap()).unwrap(),
        other => other.to_string(),
    };
    let mut c = s.open_cursor(sql).unwrap();
    let mut found = Vec::new();
    while let Some(r) = c.fetch().unwrap() {
        found.push(r.iter().map(shown).collect::<Vec<_>>().join(","));
    }
    found.sort();
    found
}

/// EXPLAIN ANALYZE of `sql` in `s`, or its error.
pub(crate) fn analyzed(s: &turborel::db::Session, sql: &str) -> String {
    explained(s, sql).unwrap_or_else(|e| format!("{e:?}"))
}

/// Whether EXPLAIN ANALYZE of `sql` in `s` notes morsels members gave.
pub(crate) fn spread(s: &turborel::db::Session, sql: &str) -> bool {
    analyzed(s, sql).contains("morsels on members=")
}

/// The rows EXPLAIN ANALYZE of `sql` in `s` shows each step gave, in order.
fn actual(s: &turborel::db::Session, sql: &str) -> Vec<String> {
    let shown = explained(s, sql).unwrap();
    shown.split("actual rows=").skip(1).map(|t| t.chars().take_while(char::is_ascii_digit).collect()).collect()
}

/// Verifies: [EXTENSION] RULES.md D1511, D1513, D1514, D1518, D1519. Every kind
/// of part, of the row store, the column store, an index's range and large
/// objects, which a member sends whole, under
/// a sort, a grouping, a hash join, window functions, DISTINCT, UNION ALL
/// and EXCEPT, gives the same rows read on one node and spread over the
/// two other members, on the primary and on a backup. Its EXPLAIN shows
/// over how many members it spreads, and EXPLAIN ANALYZE that members
/// gave morsels, and the rows each step gave as read alone. A query whose
/// rows divide by zero fails spread with the whole error it fails with
/// alone. A part reading too few rows to be worth it is not spread. A
/// window part computed by batch read its stream whole here and spread
/// nothing though EXPLAIN said it spread, which the window query fails
/// without its fix.
#[test]
fn a_spread_part_gives_the_rows_read_on_one_node() {
    let group = Group::new("spread-rows", 3);
    made(&group);
    let primary = group.primary();
    let backup = (primary + 1) % 3;
    for at in [primary, backup] {
        let db = &group.nodes[at].db;
        let (alone, spread_out) = (reader(db, "Y", 0), reader(db, "Y", 2));
        for sql in QUERIES {
            let expected = ordered(&alone, sql);
            assert!(eventually(|| spread(&spread_out, sql)), "node {at} spreads {sql}:\n{}", analyzed(&spread_out, sql));
            assert_eq!(ordered(&spread_out, sql), expected, "node {at}: {sql}");
            drop(spread_out.rollback());
        }
        assert_eq!(actual(&spread_out, QUERIES[1]), actual(&alone, QUERIES[1]), "node {at} counts each step's rows alike");
        let failing = "SELECT K / (V - 17) FROM R WHERE V < 900 ORDER BY K";
        assert_eq!(rows(&spread_out, failing).err(), rows(&alone, failing).err(), "node {at} fails as alone");
        let (spread_error, alone_error) = (failed(&spread_out, failing), failed(&alone, failing));
        assert!(!spread_error.is_empty(), "node {at} fails spread");
        assert_eq!(spread_error, alone_error, "node {at} fails with the error read alone, whole");
        drop((alone.rollback(), spread_out.rollback()));
        let plan = shown(&spread_out, &format!("EXPLAIN {}", QUERIES[1])).unwrap();
        assert!(plan.contains("spread over up to 2 members"), "{plan}");
        let point = shown(&spread_out, "EXPLAIN SELECT V FROM R WHERE K = 7").unwrap();
        assert!(!point.contains("spread"), "{point}");
        drop(spread_out.rollback());
    }
    group.stop_all();
}

/// The whole error `sql` fails with in `s`, its code, message, rule,
/// SQLSTATE and triggered actions, as it is written out, or none.
fn failed(s: &turborel::db::Session, sql: &str) -> String {
    let fetched = s.open_cursor(sql).and_then(|mut c| {
        while c.fetch()?.is_some() {}
        Ok(())
    });
    fetched.err().map(|e| format!("{e:?}")).unwrap_or_default()
}

/// Verifies: [EXTENSION] RULES.md D1516. A user granted SELECT on a view
/// of R alone reads its rows spread or not, the members declining the part
/// read through it, which notes them read here. A user granted SELECT on R
/// has the members give the same part's morsels.
#[test]
fn a_member_reads_a_part_as_the_session_that_asked_it() {
    let group = Group::new("spread-rights", 3);
    made(&group);
    group.on_primary(|db| {
        let s = db.session("Y");
        // A try a view change cut short may have made it.
        if rows(&s, "SELECT TABLE_NAME FROM INFORMATION_SCHEMA.VIEWS WHERE TABLE_NAME = 'SOME_R'")?.is_empty() {
            s.run("CREATE VIEW SOME_R AS SELECT K, V FROM R").map_err(|e| e.code)?;
        }
        for (user, what) in [("VIEWER", "SOME_R"), ("READER", "R")] {
            Group::user(db, user)?;
            s.run(&format!("GRANT SELECT ON {what} TO {user}")).map_err(|e| e.code)?;
        }
        s.commit().map_err(|e| e.code)
    });
    let db = &group.nodes[group.primary()].db;
    let (through_view, through_table) = ("SELECT K FROM Y.SOME_R WHERE V < 300 ORDER BY K", "SELECT K FROM Y.R WHERE V < 300 ORDER BY K");
    let expected = rows(&reader(db, "Y", 0), through_table).unwrap();
    let viewer = reader(db, "VIEWER", 2);
    assert!(eventually(|| rows(&viewer, through_view).as_ref() == Ok(&expected)));
    let mut shown = String::new();
    let declined = eventually(|| {
        shown = analyzed(&viewer, through_view);
        shown.contains("rerun here=")
    });
    assert!(declined && !shown.contains("morsels on members="), "{shown}");
    let reading = reader(db, "READER", 2);
    assert!(eventually(|| spread(&reading, through_table)), "{}", analyzed(&reading, through_table));
    assert_eq!(rows(&reading, through_table), Ok(expected));
    drop((viewer, reading));
    group.stop_all();
}

/// The shapes spreading was weighed against. They are a scan its zones
/// pass wholly by, one of a hundredth of the rows, a text filter and
/// a grouping of the whole table.
const MEASURED: [&str; 4] = [
    "SELECT K FROM C WHERE V < 0",
    "SELECT K FROM C WHERE V < 30",
    "SELECT COUNT(*) FROM L WHERE T LIKE '%777%'",
    "SELECT G, COUNT(*), SUM(V) FROM R GROUP BY G ORDER BY G",
];

/// Verifies: [EXTENSION] RULES.md D1517, D1518. On the settings' defaults
/// no part spreads. A session reading in parts of few morsels on two
/// threads, EXECUTOR.SPREAD_MEMBERS and EXECUTOR.SPREAD_MORSEL_COST left
/// as they are, shows no member in the plan of any shape measured, nor in
/// what it ran. Asked two members, with the links at their default cost,
/// the shapes are still read here, as none reads enough past what opening
/// a part and taking its rows back cost. The same session with links costing
/// nothing spreads a part of the same tables, so a part is there to spread.
#[test]
fn a_part_is_read_here_on_the_defaults() {
    let group = Group::new("spread-defaults", 3);
    made(&group);
    let db = &group.nodes[group.primary()].db;
    let s = db.session("Y");
    for set in &PARTS[..3] {
        s.run(set).unwrap();
    }
    for sql in MEASURED {
        let plan = shown(&s, &format!("EXPLAIN {sql}")).unwrap();
        assert!(!plan.contains("spread"), "{sql} on the defaults:\n{plan}");
        assert!(!spread(&s, sql), "{sql} on the defaults:\n{}", analyzed(&s, sql));
    }
    s.run("SET EXECUTOR.SPREAD_MEMBERS = 2").unwrap();
    for sql in MEASURED {
        let plan = shown(&s, &format!("EXPLAIN {sql}")).unwrap();
        assert!(!plan.contains("spread"), "{sql} asked two members:\n{plan}");
    }
    s.run(PARTS[3]).unwrap();
    assert!(eventually(|| spread(&s, QUERIES[2])), "{}", analyzed(&s, QUERIES[2]));
    drop(s);
    group.stop_all();
}
