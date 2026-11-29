//! Databases made the same way by many modules, with SQL-invoked function
//! calls on or of schema A's table T (K, N). One opened from files is
//! `shared.rs`'s `opened`.

use turborel::db::{Database, Session};
use turborel::value::{DataType, Spelled, Value};

/// A database in memory whose statements may call functions as SQL.FUNCTION_CALLS ON allows.
pub fn calling() -> Database {
    let db = Database::new();
    db.set_setting("SQL.FUNCTION_CALLS", &Value::Char("ON".into())).unwrap();
    db
}

/// `calling`, with schema A's table ONE (X) of one row, and a session of A.
pub fn calling_one() -> (Database, Session) {
    let db = calling();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE ONE (X INTEGER)").unwrap();
    let a = db.session("A");
    a.run("INSERT INTO ONE VALUES (1)").unwrap();
    (db, a)
}

/// Schema A holds T (K, N).
pub fn defined() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, N INTEGER)").unwrap();
    db
}

/// `defined`, T holding rows (1, 10), (2, 20), (3, 30).
pub fn defined_rows() -> Database {
    let db = defined();
    db.session("A").run("INSERT INTO T VALUES (1, 10), (2, 20), (3, 30)").unwrap();
    db
}

/// An INTEGER host parameter's type.
pub fn integer() -> DataType {
    DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer }
}
