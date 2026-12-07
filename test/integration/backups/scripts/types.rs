//! The round trip of SCRIPT DATABASE of the family types (RULES.md D4160,
//! D4172, D4173). Collations, domains, distinct and structured types with
//! their method specifications, casts, orderings, transforms and sequence
//! generators are made again by the script, and each generator goes on
//! from the value it would give next.

use std::sync::atomic::{AtomicBool, Ordering};

use turborel::db::{Database, Session};

use super::{OWNER, owned, remade, replay, same, script};
use crate::common::{query, rows};

/// The function every cast, ordering and transform of S.VEC names, by its
/// specific name S.VX_KEY. It is made by the script's family texts, so it
/// is made here only where the script does not make it.
const VX: &str = "CREATE FUNCTION S.VX (V S.VEC) RETURNS INTEGER SPECIFIC S.VX_KEY DETERMINISTIC CONTAINS SQL RETURN V.X";

/// The schema every test makes, owned by OWNER.
const SCHEMA: &str = "CREATE SCHEMA S AUTHORIZATION OWNER";

/// The generators of `typed`.
const SEQUENCES: [&str; 5] = ["S.UP", "S.DOWN", "S.FRESH", "S.DONE", "S.MOVED"];

/// Runs `statements` in `s`, each then committed.
fn ran(s: &Session, statements: &[&str]) {
    for sql in statements {
        s.run(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        s.commit().unwrap();
    }
}

/// A copy of `db` made by its script. Where the script does not make
/// schema S, or the function `VX` that the script of a database holding
/// S.VEC needs, the copy is given it first, as other families make them.
fn copied(db: &Database) -> Database {
    let mut statements = script(&db.session(OWNER), "");
    let copy = owned();
    if !statements.iter().any(|s| s.starts_with("CREATE SCHEMA S")) {
        copy.schema(SCHEMA).unwrap();
    }
    let vec_at = statements.iter().position(|s| s.starts_with("CREATE TYPE S.VEC "));
    if let Some(at) = vec_at.filter(|_| !statements.iter().any(|s| s.starts_with("CREATE FUNCTION S.VX "))) {
        statements.insert(at + 1, VX.to_owned());
    }
    replay(&copy, &statements);
    copy
}

/// The next value of each of `names` in `s`, or "none" if it gives none,
/// each drawn and then rolled back, which leaves the value drawn.
fn next_values(s: &Session, names: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for name in names {
        let drawn = rows(s, &format!("SELECT NEXT VALUE FOR {name} FROM (VALUES (0)) AS X (Z)"));
        out.push(drawn.ok().and_then(|mut v| v.pop()).unwrap_or_else(|| "none".to_owned()));
        s.rollback().unwrap();
    }
    out
}

/// The greatest of the values of `sql`'s one column in `s`, 0 if none.
fn greatest(s: &Session, sql: &str) -> i64 {
    let most = query(s, sql).iter().map(|v| v.trim().parse::<i64>().unwrap()).max().unwrap_or(0);
    s.commit().unwrap();
    most
}

/// A database of schema S holding a collation of each pad, domains with
/// collations, defaults of each kind and named constraints deferrable and
/// not, distinct types with and without the ordering their definitions
/// give, structured types of each reference representation with a
/// subtype, method specifications of each kind, an ordering by STATE, and
/// sequence generators drawn from, restarted, cycled and exhausted.
fn typed() -> Database {
    let db = owned();
    db.schema(SCHEMA).unwrap();
    ran(
        &db.session(OWNER),
        &[
            "CREATE COLLATION S.PADDED FOR SQL_TEXT FROM UNICODE PAD SPACE",
            "CREATE COLLATION S.BARE FOR SQL_TEXT FROM CASE_INSENSITIVE NO PAD",
            "CREATE DOMAIN S.CODE AS VARCHAR(10) COLLATE S.BARE DEFAULT 'NONE' CONSTRAINT S.CODE_SHORT CHECK (CHARACTER_LENGTH(VALUE) > 1) \
             DEFERRABLE INITIALLY DEFERRED CONSTRAINT S.CODE_UP CHECK (VALUE = UPPER(VALUE))",
            "CREATE DOMAIN S.STAMP AS TIMESTAMP(3) DEFAULT CURRENT_TIMESTAMP(3)",
            "CREATE DOMAIN S.WHO AS VARCHAR(128) DEFAULT CURRENT_USER CHECK (VALUE <> '') DEFERRABLE",
            "CREATE TYPE S.MONEY AS DECIMAL(9, 2) FINAL CAST (SOURCE AS DISTINCT) WITH TO_MONEY CAST (DISTINCT AS SOURCE) WITH \
             FROM_MONEY INSTANCE METHOD DOUBLED () RETURNS S.MONEY SPECIFIC S.MONEY_DOUBLED DETERMINISTIC CONTAINS SQL \
             RETURNS NULL ON NULL INPUT",
            "CREATE DOMAIN S.AMOUNT AS DECIMAL(9, 2) DEFAULT 0.50",
            "CREATE TYPE S.TAGS AS VARCHAR(5) ARRAY[4] FINAL",
            "CREATE TYPE S.NOTE AS CHARACTER LARGE OBJECT(1M) FINAL",
            "DROP ORDERING FOR S.NOTE RESTRICT",
            "CREATE TYPE S.SHAPE AS (NAME VARCHAR(20) DEFAULT 'shape' COLLATE S.PADDED, SIDES INTEGER) NOT INSTANTIABLE NOT FINAL \
             REF USING INTEGER STATIC METHOD UNIT () RETURNS S.SHAPE SPECIFIC S.SHAPE_UNIT NOT DETERMINISTIC READS SQL DATA \
             CALLED ON NULL INPUT, INSTANCE METHOD AREA (SCALE DOUBLE PRECISION) RETURNS DOUBLE PRECISION SPECIFIC S.SHAPE_AREA \
             DETERMINISTIC CONTAINS SQL",
            "CREATE TYPE S.SQUARE UNDER S.SHAPE AS (SIDE DOUBLE PRECISION, PRICE S.MONEY) INSTANTIABLE FINAL OVERRIDING METHOD \
             AREA (SCALE DOUBLE PRECISION) RETURNS DOUBLE PRECISION SPECIFIC S.SQUARE_AREA, CONSTRUCTOR METHOD SQUARE \
             (SIDE DOUBLE PRECISION) RETURNS S.SQUARE SPECIFIC S.SQUARE_NEW SELF AS RESULT DETERMINISTIC CONTAINS SQL",
            "CREATE TYPE S.POINT AS (X INTEGER, Y INTEGER) NOT FINAL",
            "CREATE ORDERING FOR S.POINT EQUALS ONLY BY STATE",
            "CREATE TYPE S.KEYED AS (K INTEGER, L VARCHAR(5), TAGS S.TAGS) INSTANTIABLE NOT FINAL REF FROM (K, L)",
            "CREATE SEQUENCE S.UP AS INTEGER START WITH 5 INCREMENT BY 3 MAXVALUE 100 MINVALUE 1 NO CYCLE",
            "CREATE SEQUENCE S.DOWN AS SMALLINT START WITH -1 INCREMENT BY -2 MAXVALUE 0 MINVALUE -9 CYCLE",
            "CREATE SEQUENCE S.FRESH",
            "CREATE SEQUENCE S.DONE AS INTEGER START WITH 1 MAXVALUE 2 NO CYCLE",
            "CREATE SEQUENCE S.MOVED AS BIGINT START WITH 10",
            "ALTER SEQUENCE S.MOVED RESTART WITH 50",
        ],
    );
    let s = db.session(OWNER);
    for (name, draws) in [("S.UP", 4), ("S.DOWN", 7), ("S.DONE", 2)] {
        for _ in 0..draws {
            query(&s, &format!("SELECT NEXT VALUE FOR {name} FROM (VALUES (0)) AS X (Z)"));
            s.commit().unwrap();
        }
    }
    db
}

/// Verifies: [EXTENSION] RULES.md D4172, D4173. The script of a database
/// holding every kind of the family makes a copy that holds the same, as
/// the Information Schema shows it, its domains' constraints and its
/// types among it. Each sequence generator of the copy
/// gives next the value the original would, after values drawn, at its
/// start if none was, at its restart value, and in its next cycle, and
/// one that has given its last value gives none.
#[test]
fn types_and_sequences_are_made_again() {
    let db = typed();
    let copy = copied(&db);
    same(&db, &copy, &[OWNER]);
    for defined in ["DOMAIN_CONSTRAINTS", "USER_DEFINED_TYPES"] {
        let read = format!("SELECT * FROM INFORMATION_SCHEMA.{defined}");
        let (mut was, mut is) = (rows(&db.session(OWNER), &read).unwrap(), rows(&copy.session(OWNER), &read).unwrap());
        was.sort();
        is.sort();
        assert_eq!(was, is, "{defined}");
    }
    let was = next_values(&db.session(OWNER), &SEQUENCES);
    assert_eq!(was.iter().map(|v| v.trim()).collect::<Vec<_>>(), ["17", "-4", "1", "none", "50"]);
    assert_eq!(next_values(&copy.session(OWNER), &SEQUENCES), was, "each generator goes on from its next value");
}

/// Verifies: [EXTENSION] RULES.md D4172. A cast, an ordering by MAP and a
/// transform are written after their type, naming their function by its
/// specific name. The ordering a distinct type's definition gives is not
/// written, and one it no longer has is dropped after its CREATE TYPE.
/// Run with the function they name, they make a copy that holds the same.
#[test]
fn casts_orderings_and_transforms_name_their_functions() {
    let db = typed();
    ran(
        &db.session(OWNER),
        &[
            "CREATE TYPE S.VEC AS (X INTEGER) NOT FINAL",
            VX,
            "CREATE ORDERING FOR S.VEC ORDER FULL BY MAP WITH FUNCTION S.VX (S.VEC)",
            "CREATE CAST (S.VEC AS INTEGER) WITH FUNCTION S.VX (S.VEC) AS ASSIGNMENT",
            "CREATE TRANSFORM FOR S.VEC G1 (FROM SQL WITH FUNCTION S.VX (S.VEC))",
        ],
    );
    let written = script(&db.session(OWNER), "");
    let at = |prefix: &str| {
        written.iter().position(|s| s.starts_with(prefix)).unwrap_or_else(|| panic!("the script writes {prefix}:\n{}", written.join("\n")))
    };
    for sql in [
        "CREATE ORDERING FOR S.VEC ORDER FULL BY MAP WITH SPECIFIC FUNCTION S.VX_KEY",
        "CREATE CAST (S.VEC AS INTEGER) WITH SPECIFIC FUNCTION S.VX_KEY AS ASSIGNMENT",
        "CREATE TRANSFORM FOR S.VEC G1 (FROM SQL WITH SPECIFIC FUNCTION S.VX_KEY)",
    ] {
        assert!(written.iter().any(|s| s == sql), "the script writes {sql}");
        assert!(at(sql) > at("CREATE TYPE S.VEC "), "{sql} follows its type");
    }
    assert!(at("DROP ORDERING FOR S.NOTE RESTRICT") > at("CREATE TYPE S.NOTE "), "the drop follows its type");
    assert!(!written.iter().any(|s| s.starts_with("CREATE ORDERING FOR S.MONEY")), "MONEY's own ordering is not written");
    let copy = copied(&db);
    same(&db, &copy, &[OWNER]);
}

/// Verifies: [EXTENSION] RULES.md D4172, D4173. The rows of tables whose
/// columns are of the family's domains and types are loaded by WITH DATA,
/// and the copy holds them, and the next value of a generator a table's
/// keys were drawn from is greater than every key.
#[test]
fn rows_of_the_types_are_loaded() {
    let db = typed();
    ran(
        &db.session(OWNER),
        &[
            "CREATE TABLE S.ITEMS (ID INTEGER, CODE S.CODE, COST S.MONEY, PAID S.AMOUNT, TAGS S.TAGS, SPOT S.POINT, NOTE S.NOTE)",
            "INSERT INTO S.ITEMS (ID, CODE, COST, TAGS, SPOT, NOTE) VALUES (NEXT VALUE FOR S.UP, 'AB', CAST(1.50 AS S.MONEY), CAST(ARRAY['a', 'b'] AS S.TAGS), \
             NEW S.POINT().X(1).Y(2), CAST('a long note' AS S.NOTE))",
            "INSERT INTO S.ITEMS (ID, CODE) VALUES (NEXT VALUE FOR S.UP, 'CD')",
        ],
    );
    let copy = remade(&db, "WITH DATA");
    same(&db, &copy, &[OWNER]);
    let s = copy.session(OWNER);
    let next = next_values(&s, &["S.UP"]);
    assert_eq!(next, next_values(&db.session(OWNER), &["S.UP"]));
    assert!(next.iter().all(|v| v.trim().parse::<i64>().unwrap() > greatest(&s, "SELECT ID FROM S.ITEMS")));
}

/// Verifies: [EXTENSION] RULES.md D4173. While a writer draws keys from a
/// generator and inserts them, each in its own transaction, the script WITH
/// DATA of one snapshot makes a copy whose generator gives next a value
/// greater than every key the copy holds, so none is given twice, and no
/// greater than the value the original gives next once the writer stops,
/// a gap being only of values drawn by transactions the snapshot does not
/// see. With no writer, the copy's next value is the original's.
#[test]
fn a_generator_goes_on_past_every_value_of_its_snapshot() {
    let db = owned();
    db.schema(SCHEMA).unwrap();
    ran(&db.session(OWNER), &["CREATE SEQUENCE S.IDS AS BIGINT", "CREATE TABLE S.LOG (ID BIGINT)"]);
    let stop = AtomicBool::new(false);
    let statements = std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let w = db.session(OWNER);
            while !stop.load(Ordering::SeqCst) {
                w.run("INSERT INTO S.LOG VALUES (NEXT VALUE FOR S.IDS)").unwrap();
                w.commit().unwrap();
            }
        });
        let s = db.session(OWNER);
        while greatest(&s, "SELECT ID FROM S.LOG") < 50 {
            std::thread::yield_now();
        }
        let statements = script(&s, "WITH DATA");
        s.commit().unwrap();
        stop.store(true, Ordering::SeqCst);
        writer.join().unwrap();
        statements
    });
    let copy = owned();
    replay(&copy, &statements);
    let c = copy.session(OWNER);
    let held = greatest(&c, "SELECT ID FROM S.LOG");
    let next: i64 = next_values(&c, &["S.IDS"]).concat().trim().parse().unwrap();
    let original: i64 = next_values(&db.session(OWNER), &["S.IDS"]).concat().trim().parse().unwrap();
    assert!(held >= 50, "the copy holds the rows of the snapshot");
    assert!(next > held, "no value is given twice: {next} after {held}");
    assert!(next <= original, "no value past the original's: {next}, {original}");
    let again = remade(&db, "WITH DATA");
    let quiet = next_values(&again.session(OWNER), &["S.IDS"]);
    assert_eq!(quiet, next_values(&db.session(OWNER), &["S.IDS"]), "with no writer it goes on from the original's next value");
}
