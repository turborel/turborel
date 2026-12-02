//! The node's hold on a database, DATABASE.HOLD (RULES.md D2485, D2486).
//! REFUSED turns away each client's login with SQLSTATE 08T01, told
//! DATABASE.HOLD_MESSAGE, and ends each session at its next request so,
//! but those of a user granted BACKUP, which go on.

use turborel::db::Database;
use turborel::value::Value;
use turborel_client::connection::{self, Trust};

use crate::common::{rows, start, state};

/// Verifies: [EXTENSION] RULES.md D2486. Held REFUSED, a login is refused
/// with SQLSTATE 08T01 and SQLCODE -919, its message the operator's as
/// written, the owner's too. An open session is ended at its next
/// request so, its transaction rolled back. A user granted the owner's
/// BACKUP logs in and its session goes on. Set OFF, logins are taken
/// again. MC/DC of the login's refusal, held REFUSED and granted BACKUP:
/// (yes, no) refused, (yes, yes) taken, and (no, no) taken.
#[test]
fn a_database_held_refused_turns_its_clients_away() {
    let db = Database::new();
    for user in ["OWNER", "BOB", "CAROL"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION CAROL CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[]);
    let mut owner = server.connect("OWNER");
    owner.query("CREATE ROLE BACKUP").unwrap();
    owner.query("GRANT BACKUP TO BOB").unwrap();
    owner.query("COMMIT").unwrap();
    let (mut bob, mut carol) = (server.connect("BOB"), server.connect("CAROL"));
    carol.query("INSERT INTO T VALUES (1)").unwrap();
    let told = "the account is suspended, call support";
    db.set_setting("DATABASE.HOLD_MESSAGE", &Value::Char(told.into())).unwrap();
    db.set_setting("DATABASE.HOLD", &Value::Char("REFUSED".into())).unwrap();
    let ended = carol.query("VALUES 1").unwrap_err();
    assert_eq!(state(&ended), ("08T01", -919));
    assert!(ended.message.contains(told), "{}", ended.message);
    for user in ["CAROL", "OWNER"] {
        let refused = connection::connect(server.address, user, &mut Trust).err().unwrap();
        assert_eq!(state(&refused), ("08T01", -919), "{user}");
        assert!(refused.to_string().contains(told), "{refused}");
    }
    assert_eq!(rows(&bob.query("SELECT COUNT(*) FROM INFORMATION_SCHEMA.BACKUPS").unwrap()), ["0"], "BACKUP's holder goes on");
    let mut again = server.connect("BOB");
    again.ping().unwrap();
    db.set_setting("DATABASE.HOLD", &Value::Char("OFF".into())).unwrap();
    let mut carol = server.connect("CAROL");
    assert_eq!(rows(&carol.query("SELECT COUNT(*) FROM T").unwrap()), ["0"], "rolled back");
    drop(owner.query("VALUES 1"));
}
