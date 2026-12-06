//! The memory limit the databases a server serves follow (RULES.md D2963,
//! D2965, D3701), as INFORMATION_SCHEMA.SERVER shows it.

use std::sync::Arc;

use turborel::db::Database;
use turborel::memory::{CONNECTION_BYTES, GivenLimit};
use turborel::value::{Decimal, Value};
use turborel_client::connection::{self, Trust};

use crate::common::{Kept, start, state};
use crate::databases::{own, serve};

const MIB: usize = 1 << 20;

/// The limit `db` follows, its source, its budget and its pool, as its
/// owner reads them in SERVER, by commas.
fn shown(db: &Database) -> String {
    read(db, "MEMORY_LIMIT, MEMORY_LIMIT_SOURCE, MEMORY_BUDGET, POOL_BYTES")
}

/// The columns `columns` of SERVER, as `db`'s owner reads them, by commas.
fn read(db: &Database, columns: &str) -> String {
    let session = db.session("OWNER");
    let query = format!("SELECT {columns} FROM INFORMATION_SCHEMA.SERVER");
    let query = query.as_str();
    let mut cursor = session.open_cursor(query).unwrap();
    let row = cursor.fetch().unwrap().unwrap();
    drop(cursor);
    session.rollback().unwrap();
    row.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
}

/// Verifies: [DESIGN] RULES.md D2963, D2965. SERVER shows no limit
/// followed until the server follows one. Then the default database
/// follows the whole of it, alone. A database served beside it takes an
/// equal share as it is served, and the default takes its own share as it
/// next reads the limit. Once the other is closed, the default's share is
/// the whole again.
#[test]
fn served_databases_share_the_limit_and_show_it() {
    let kept = Kept::default();
    let home = own(&kept);
    let server = start(&home, &[]);
    assert_eq!(shown(&home), "NULL,NONE,1073741824,134217728");
    server.databases.follow_memory(Arc::new(GivenLimit::new(Some(512 * MIB)))).unwrap();
    assert_eq!(shown(&home), "536870912,PROGRAM,402653184,134217728");
    let beside = own(&kept);
    serve(&server, "BESIDE", &beside);
    assert_eq!(shown(&beside), "268435456,PROGRAM,201326592,67108864", "its share as it is served");
    home.reread_memory().unwrap();
    assert_eq!(shown(&home), "268435456,PROGRAM,201326592,67108864", "the default's share, read again");
    server.databases.close("BESIDE").unwrap();
    assert_eq!(home.reread_memory().unwrap().followed.limit, Some(512 * MIB), "the whole again");
}

/// The most logins a test makes before one is refused, past what a budget
/// of 96 MiB holds of charges of `CONNECTION_BYTES`.
const MOST_LOGINS: usize = 32;

/// Verifies: [DESIGN] RULES.md D3910. Under a limit of 128 MiB the
/// server's limit of connections is by default those half the budget of
/// 96 MiB holds, 14, and the pool keeps its quarter of the limit beside
/// their charges. With SERVER.MAX_CONNECTIONS set past what the memory
/// holds, the pool shrinks to its floor, a sixteenth of the budget, and a
/// login past what the budget holds is refused (SQLSTATE 08004), never
/// taken, counted, shown and told. Each connection logged in is charged
/// its footprint, and one ended gives it back, so another logs in.
#[test]
fn logins_past_what_the_memory_holds_are_refused() {
    let kept = Kept::default();
    let home = own(&kept);
    let server = start(&home, &[]);
    server.databases.follow_memory(Arc::new(GivenLimit::new(Some(128 * MIB)))).unwrap();
    assert_eq!(home.setting("SERVER.MAX_CONNECTIONS").unwrap().to_string(), "14", "half the budget's");
    assert_eq!(shown(&home), "134217728,PROGRAM,100663296,33554432", "a quarter of the limit, beside 14");
    home.set_setting("SERVER.MAX_CONNECTIONS", &Value::Exact(Decimal::new(100, 0))).unwrap();
    assert_eq!(read(&home, "POOL_BYTES, MAX_CONNECTIONS"), "6291456,100", "the pool's floor");
    let mut held = Vec::new();
    let refused = loop {
        match connection::connect(server.address, "X", &mut Trust) {
            Ok(c) => held.push(c),
            Err(e) => break e,
        }
        assert!(held.len() < MOST_LOGINS, "no login refused");
    };
    assert_eq!(state(&refused).0, "08004");
    assert!(refused.message.contains("as many connections as its memory holds"), "{}", refused.message);
    let charged = held.len().saturating_mul(CONNECTION_BYTES);
    assert_eq!(read(&home, "CONNECTIONS_CHARGED, REFUSED_OVER_MEMORY"), format!("{charged},1"));
    assert_eq!(kept.of("ConnectionsOverMemory").len(), 1, "told");
    drop(held.pop());
    let again = (0..200).find_map(|_| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        connection::connect(server.address, "X", &mut Trust).ok()
    });
    assert!(again.is_some(), "a charge given back makes room");
}
