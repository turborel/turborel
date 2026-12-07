//! The memory limit the databases a server serves follow (RULES.md D2963,
//! D2965, D3701), as INFORMATION_SCHEMA.SERVER shows it, and the memory its
//! connections are charged (D3910).

use std::sync::Arc;

use turborel::db::Database;
use turborel::memory::{COPY_BYTES, FLOOR_BYTES, GivenLimit};
use turborel::value::{Decimal, Value};
use turborel_client::connection::{self, Trust};

use crate::common::{Kept, start, state};
use crate::databases::{own, serve};

const MIB: usize = 1 << 20;
/// The most copies of pages a thread keeps, 256 inner nodes and 128
/// leaves.
const MOST_COPIES: usize = 384;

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

/// The most logins a test makes before one is refused.
const MOST_LOGINS: usize = 400;

/// SERVER's columns of the connections' memory, by commas.
const CHARGES: &str = "CONNECTIONS_CHARGED, COPIES_PER_THREAD, REFUSED_OVER_MEMORY, POOL_BYTES";

/// Sets `db`'s SERVER.MAX_CONNECTIONS to `most`.
fn most_connections(db: &Database, most: i128) {
    db.set_setting("SERVER.MAX_CONNECTIONS", &Value::Exact(Decimal::new(most, 0))).unwrap();
}

/// The columns of `CHARGES` as numbers.
fn charges(db: &Database) -> Vec<usize> {
    read(db, CHARGES).split(',').map(|n| n.parse().unwrap()).collect()
}

/// Verifies: [DESIGN] RULES.md D3910. Under a limit of 512 MiB, 256
/// connections all log in. SERVER.MAX_CONNECTIONS keeps its default of
/// 100 under the limit. Their floors are charged, the copies each thread
/// may keep shrink to fit what the budget leaves, the pool keeps its size,
/// and no login is refused.
#[test]
fn many_connections_shrink_the_copies_and_are_admitted() {
    let kept = Kept::default();
    let home = own(&kept);
    let server = start(&home, &[]);
    server.databases.follow_memory(Arc::new(GivenLimit::new(Some(512 * MIB)))).unwrap();
    assert_eq!(read(&home, "MAX_CONNECTIONS, POOL_BYTES"), "100,134217728", "the default kept");
    most_connections(&home, 300);
    let held: Vec<_> = (0..256).map(|_| connection::connect(server.address, "X", &mut Trust).unwrap()).collect();
    let [charged, copies, refused, pool] = charges(&home)[..] else { panic!("four columns") };
    assert_eq!((refused, pool), (0, 128 * MIB), "none refused, the pool kept");
    assert!(copies < MOST_COPIES, "the copies shrunk to {copies}");
    assert_eq!(charged, 256 * FLOOR_BYTES + 256 * copies * COPY_BYTES, "the floors and the copies");
    drop(held);
}

/// Verifies: [DESIGN] RULES.md D3910. Under a limit of 128 MiB, a budget
/// of 96 MiB, the copies each thread may keep shrink as connections log
/// in, the pool keeping its quarter of the limit. Past what the copies
/// give back, the pool gives way to the connections' floors, down to a
/// work area's sixteenth of the budget. A login whose floor does not fit even then is
/// refused (SQLSTATE 08004), never taken, counted, shown and told. As
/// connections end, the copies and the pool grow back, and another logs
/// in.
#[test]
fn logins_past_what_the_memory_holds_are_refused() {
    let kept = Kept::default();
    let home = own(&kept);
    let server = start(&home, &[]);
    server.databases.follow_memory(Arc::new(GivenLimit::new(Some(128 * MIB)))).unwrap();
    most_connections(&home, 400);
    assert_eq!(charges(&home), [0, MOST_COPIES, 0, 32 * MIB], "a quarter of the limit");
    let mut held: Vec<_> = (0..64).map(|_| connection::connect(server.address, "X", &mut Trust).unwrap()).collect();
    let [_, copies, refused, pool] = charges(&home)[..] else { panic!("four columns") };
    assert!(copies < MOST_COPIES && (refused, pool) == (0, 32 * MIB), "the copies first: {copies} {refused} {pool}");
    let refusal = loop {
        match connection::connect(server.address, "X", &mut Trust) {
            Ok(c) => held.push(c),
            Err(e) => break e,
        }
        assert!(held.len() < MOST_LOGINS, "no login refused");
    };
    assert_eq!(state(&refusal).0, "08004");
    assert!(refusal.message.contains("as many connections as its memory holds"), "{}", refusal.message);
    let [charged, copies, refused, pool] = charges(&home)[..] else { panic!("four columns") };
    assert!(held.len() > 128 && (6 * MIB..32 * MIB).contains(&pool), "the pool gave way: {} {pool}", held.len());
    assert_eq!((charged, copies, refused), (held.len() * FLOOR_BYTES, 0, 1));
    assert_eq!(kept.of("ConnectionsOverMemory").len(), 1, "told");
    held.truncate(8);
    let grown = (0..500).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        charges(&home)[1] > 0 && charges(&home)[3] == 32 * MIB
    });
    assert!(grown, "the copies and the pool grow back: {:?}", charges(&home));
    assert!(connection::connect(server.address, "X", &mut Trust).is_ok(), "a floor given back makes room");
}
