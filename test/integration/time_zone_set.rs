//! A session's time zone displacement [ISO/IEC 9075-2:2023 §4.45.2,
//! §19.4], parsed once as it is set (RULES.md D3861). A session has an
//! original displacement, which cannot be changed, and a current default
//! one, which SET TIME ZONE changes, and SET SESSION.TIME_ZONE
//! [EXTENSION] as it does. Each statement is bound with the current
//! default one as it begins.

use turborel::db::{Database, Session};
use turborel::params::Params;
use turborel::value::{DataType, Value};

use crate::common::rows;

/// SQLSTATE 22009, data exception, invalid time zone displacement value.
const INVALID: &str = "22009";

/// A database whose SESSION.TIME_ZONE is `zone`, of a table T of one row.
fn database(zone: &str) -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    db.set_setting("SESSION.TIME_ZONE", &Value::Char(zone.into())).unwrap();
    db
}

/// The displacement the next statement of `s` is bound with, as its hour
/// and minute.
fn zone(s: &Session) -> String {
    let read = rows(s, "SELECT EXTRACT(TIMEZONE_HOUR FROM CURRENT_TIMESTAMP), EXTRACT(TIMEZONE_MINUTE FROM CURRENT_TIMESTAMP) FROM T");
    s.commit().unwrap();
    read.unwrap().concat()
}

/// The SQLSTATE `sql` fails with, run in `s`.
fn refused(s: &Session, sql: &str) -> String {
    s.run(sql).err().map_or_else(String::new, |e| e.sqlstate().as_str().to_owned())
}

/// Verifies: [ISO/IEC 9075-2:2023 §19.4 GR1b i, §4.7.2]. A value not null
/// from the least permitted displacement, -12:59 here (IL061), to the
/// greatest, +14:00 (IL062), becomes the current default displacement, by
/// SET TIME ZONE and by SET SESSION.TIME_ZONE alike, and binds each
/// statement after it.
#[test]
fn a_displacement_in_range_is_set_19_4() {
    let s = database("+00:00").session("A");
    s.run("SET TIME ZONE INTERVAL '05:30' HOUR TO MINUTE").unwrap();
    assert_eq!(zone(&s), "5,30");
    s.run("SET TIME ZONE INTERVAL -'12:59' HOUR TO MINUTE").unwrap();
    assert_eq!(zone(&s), "-12,-59", "the least");
    s.run("SET SESSION.TIME_ZONE = '+14:00'").unwrap();
    assert_eq!(zone(&s), "14,0", "the greatest");
}

/// Verifies: [ISO/IEC 9075-2:2023 §19.4 GR1b ii]. A displacement past the
/// range, or the null value, raises SQLSTATE 22009, by SET TIME ZONE and
/// by SET SESSION.TIME_ZONE alike. The displacement is set only by GR1b
/// i, so the one set before stays. A value refused through the API leaves
/// it too (RULES.md D3861).
#[test]
fn a_displacement_out_of_range_or_null_is_refused_and_changes_nothing_19_4() {
    let s = database("+00:00").session("A");
    s.run("SET TIME ZONE INTERVAL '03:00' HOUR TO MINUTE").unwrap();
    for sql in [
        "SET TIME ZONE INTERVAL '14:01' HOUR TO MINUTE",
        "SET TIME ZONE INTERVAL -'13:00' HOUR TO MINUTE",
        "SET TIME ZONE CAST(NULL AS INTERVAL HOUR TO MINUTE)",
        "SET SESSION.TIME_ZONE = '+14:01'",
        "SET SESSION.TIME_ZONE = '-13:00'",
    ] {
        assert_eq!(refused(&s, sql), INVALID, "{sql}");
        s.rollback().unwrap();
        assert_eq!(zone(&s), "3,0", "{sql} left the one before");
    }
    // A setting's value is a <value specification>, which the null value
    // reaches as a parameter's, not as the keyword NULL.
    let mut null = Params::new().declare("Z", DataType::varying(6), Value::Null);
    let set = s.execute("SET SESSION.TIME_ZONE = :Z", &mut null);
    assert_eq!(set.err().map(|e| e.sqlstate().as_str().to_owned()).as_deref(), Some(INVALID), "the null value");
    s.rollback().unwrap();
    assert_eq!(zone(&s), "3,0", "the null value left the one before");
    assert!(s.set_setting("SESSION.TIME_ZONE", &Value::Char("+25:00".into())).is_err());
    assert_eq!(zone(&s), "3,0", "the API's refusal left it too");
}

/// Verifies: [ISO/IEC 9075-2:2023 §19.4 GR1a, §4.45.2]. LOCAL sets the
/// current default displacement to the session's original one. That is
/// the database's SESSION.TIME_ZONE as the session's first statement
/// began (ID044), and it cannot be changed, so a later change of the
/// database's leaves the session's original, and its displacement while
/// it set none, as they were. A session begun after takes the new one.
#[test]
fn local_restores_the_original_displacement_which_never_changes_19_4() {
    let db = database("+02:00");
    let s = db.session("A");
    assert_eq!(zone(&s), "2,0", "the original");
    db.set_setting("SESSION.TIME_ZONE", &Value::Char("-03:00".into())).unwrap();
    assert_eq!(zone(&s), "2,0", "the original is not changed");
    s.run("SET TIME ZONE INTERVAL '07:00' HOUR TO MINUTE").unwrap();
    assert_eq!(zone(&s), "7,0");
    s.run("SET TIME ZONE LOCAL").unwrap();
    assert_eq!(zone(&s), "2,0", "LOCAL gives the original again");
    s.run("SET SESSION.TIME_ZONE = '+08:00'").unwrap();
    assert_eq!(zone(&s), "8,0");
    s.run("SET SESSION.TIME_ZONE = DEFAULT").unwrap();
    assert_eq!(zone(&s), "2,0", "a reset gives the original as LOCAL does");
    assert_eq!(zone(&db.session("A")), "-3,0", "a session begun after takes the database's now");
}

/// Verifies: [ISO/IEC 9075-2:2023 §19.4 SR1]. The value's declared type
/// is INTERVAL HOUR TO MINUTE, and another is refused before any
/// displacement is set.
#[test]
fn a_value_of_another_type_is_refused_19_4() {
    let s = database("+01:00").session("A");
    assert!(s.run("SET TIME ZONE INTERVAL '5' DAY").is_err());
    s.rollback().unwrap();
    assert_eq!(zone(&s), "1,0");
}
