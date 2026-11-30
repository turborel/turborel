//! The routine debugger's fixtures over the native protocol, shared by
//! its test modules (RULES.md R-TEST-10). ANN owns the database and a
//! procedure to debug, a target connection runs a statement on a thread of
//! its own, and a debugger hears its pauses.

use std::net::TcpStream;
use std::thread::JoinHandle;
use std::time::Duration;

use turborel::db::Database;
use turborel_client::connection::Connection;
use turborel_client::debug::{Event, Paused};

/// How long a test waits for an event that comes.
pub const COMES: Duration = Duration::from_secs(20);
/// A database whose owner is ANN, beside the user BOB.
pub fn database() -> Database {
    let db = Database::new();
    db.create_user("ANN", b"x").unwrap();
    db.create_user("BOB", b"x").unwrap();
    db
}

/// `database`, with ANN's schema holding T (K) and the procedure P, its
/// lines numbered from its CREATE's. Line 4 sets Y, and line 5 inserts it.
pub fn defined() -> Database {
    let db = database();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE T (K INTEGER)").unwrap();
    let ann = db.session("ANN");
    ann.run(
        "CREATE PROCEDURE P (IN X INTEGER) MODIFIES SQL DATA\n\
         BEGIN\n\
         \x20 DECLARE Y INTEGER DEFAULT 0;\n\
         \x20 SET Y = X * 2;\n\
         \x20 INSERT INTO T VALUES (Y);\n\
         END",
    )
    .unwrap();
    ann.commit().unwrap();
    db
}

/// `connection` running `sql` on a thread of its own, a statement under
/// autocommit. It gives its outcome's SQLCODE, once it ends.
pub fn running(mut connection: Connection<TcpStream>, sql: &'static str) -> JoinHandle<(Connection<TcpStream>, i32)> {
    std::thread::spawn(move || {
        connection.set_autocommit(true);
        let code = connection.query(sql).map_or_else(|f| f.sqlcode, |_| 0);
        (connection, code)
    })
}

/// The next pause `debugger` hears of.
pub fn paused(debugger: &mut Connection<TcpStream>) -> Paused {
    match debugger.debug_wait(Some(COMES)).unwrap() {
        Some(Event::Paused(p)) => p,
        other => panic!("not a pause: {other:?}"),
    }
}

/// The value of `name` in the frame paused in, as text.
pub fn value(p: &Paused, name: &str) -> String {
    let f = p.frames.last().unwrap();
    f.parameters.iter().chain(&f.variables).find(|n| n.name == name).map(|n| n.value.to_string()).unwrap()
}
