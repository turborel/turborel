//! What a server shows of itself (RULES.md D42, D520). It shows its
//! connections in INFORMATION_SCHEMA.CONNECTIONS, and its counts in
//! INFORMATION_SCHEMA.SERVER, to the database's owner, with a store's
//! claim and counts of a database kept on one (RULES.md D3542).

use std::sync::Arc;

use turborel::backup::{BackupTarget, MemoryTarget};
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::{StoreFileSystem, StoreOptions};
use turborel::value::Value;
use turborel_client::connection::{self, Trust};
use turborel_server::settings::{MAX_CONNECTIONS, SOCKET};

use crate::common::{pki, rows, secured, start, state};

/// Verifies: [DESIGN] RULES.md D42, D43, D520. A server shows the
/// database's owner each connection it serves, its user, whether it is
/// secure, and whether it runs a statement. It shows its counts too. They
/// are workers running a statement, statements waiting, connections, and
/// those refused past SERVER.MAX_CONNECTIONS. Another user sees their own
/// connection alone, and none of the counts.
#[test]
fn a_server_shows_its_connections_to_the_owner() {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    let server = start(&db, &[(MAX_CONNECTIONS, 2)]);
    let mut owner = server.connect("OWNER");
    let mut other = server.connect("X");
    let connections = "SELECT ID, USER_NAME, SECURE, STATE FROM INFORMATION_SCHEMA.CONNECTIONS ORDER BY ID";
    assert_eq!(rows(&owner.query(connections).unwrap()), ["1,OWNER,NO,RUNNING", "2,X,NO,IDLE"]);
    let refused = connection::connect(server.address, "Y", &mut Trust).err().unwrap();
    assert_eq!(state(&refused).0, "08004");
    let counts = "SELECT WORKERS_BUSY, STATEMENTS_WAITING, CONNECTIONS, REFUSED, CLOSED_UNTOLD FROM INFORMATION_SCHEMA.SERVER";
    assert_eq!(rows(&owner.query(counts).unwrap()), ["1,0,2,1,0"], "the owner's statement runs");
    assert_eq!(rows(&other.query(connections).unwrap()), ["2,X,NO,RUNNING"], "its own alone");
    assert_eq!(rows(&other.query(counts).unwrap()), Vec::<String>::new());
}

/// Verifies: [DESIGN] RULES.md D334, D43. INFORMATION_SCHEMA.SERVER shows
/// the database's owner its transactions committed and rolled back since
/// it was opened, of every session, embedded or served, each counted as
/// its diagnostics area counts it. `Database::transactions_ended` gives
/// the same counts. Another user sees none.
#[test]
fn a_server_counts_the_transactions_ended() {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[]);
    let mut owner = server.connect("OWNER");
    let mut other = server.connect("X");
    let before = db.transactions_ended();
    let embedded = db.session("X");
    embedded.run("INSERT INTO T VALUES (1)").unwrap();
    embedded.commit().unwrap();
    embedded.run("INSERT INTO T VALUES (2)").unwrap();
    embedded.rollback().unwrap();
    other.query("INSERT INTO T VALUES (3)").unwrap();
    other.query("ROLLBACK").unwrap();
    let ended = db.transactions_ended();
    assert_eq!((ended.committed, ended.rolled_back), (before.committed + 1, before.rolled_back + 2));
    let counts = "SELECT COMMITTED, ROLLED_BACK FROM INFORMATION_SCHEMA.SERVER";
    assert_eq!(rows(&owner.query(counts).unwrap()), [format!("{},{}", ended.committed, ended.rolled_back)]);
    assert_eq!(rows(&other.query(counts).unwrap()), Vec::<String>::new(), "not the owner");
}

/// Times a client connects and ends its connection.
const ENDED: u32 = 300;

/// Verifies: [DESIGN] RULES.md D42, D520. A connection's row of
/// INFORMATION_SCHEMA.CONNECTIONS goes before its client sees it closed.
/// Once a client has ended its connection, the owner, reading embedded,
/// never finds it listed, nor counted in INFORMATION_SCHEMA.SERVER.
///
/// Regression test (R-TEST-7). The row went only once the connection's
/// task ended, after the socket closed, so it was listed a moment after.
#[test]
fn a_connection_its_client_saw_closed_is_not_listed() {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    let server = start(&db, &[]);
    let owner = db.session("OWNER");
    let listed = "SELECT (SELECT COUNT(*) FROM INFORMATION_SCHEMA.CONNECTIONS), CONNECTIONS FROM INFORMATION_SCHEMA.SERVER";
    for _ in 0..ENDED {
        server.connect("X").terminate().unwrap();
        let mut cursor = owner.open_cursor(listed).unwrap();
        let row = cursor.fetch().unwrap().unwrap();
        drop(cursor);
        assert_eq!((row[0].to_string(), row[1].to_string()), ("0".to_owned(), "0".to_owned()), "none listed nor counted");
    }
    owner.rollback().unwrap();
}

/// Verifies: [DESIGN] RULES.md D56, D43. A server's own files are shown to
/// the database's owner in INFORMATION_SCHEMA.FILES, of KIND SERVER and
/// no CLASS, as they are not the database's. They are its TLS certificate
/// chain and key, read once as it took TLS and closed, and its Unix
/// socket or, on Windows, named pipe, open while it listens. Another user
/// sees none.
#[test]
fn a_server_shows_its_files_to_the_owner() {
    let pki = pki("shown-files");
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    secured(&db, &pki, "ON");
    let mut expected = vec![format!("{},NO,1", pki.chain.display()), format!("{},NO,1", pki.key.display())];
    if cfg!(any(unix, windows)) {
        let socket = pki.scratch.socket("s");
        db.set_setting(SOCKET, &Value::Char(socket.display().to_string().into())).unwrap();
        expected.push(format!("{},YES,0", socket.display()));
    }
    let server = start(&db, &[]);
    let files = "SELECT PATH, IS_OPEN, READS FROM INFORMATION_SCHEMA.FILES WHERE KIND = 'SERVER' AND CLASS IS NULL ORDER BY PATH";
    assert_eq!(rows(&server.connect("OWNER").query(files).unwrap()), expected);
    assert_eq!(rows(&server.connect("X").query(files).unwrap()), Vec::<String>::new(), "not the owner");
}

/// Verifies: [EXTENSION] RULES.md D1488, D1487. Each connection counts the
/// bytes of the frames it received and sent, which grow with each query,
/// and SERVER sums them of the connections served and those closed. SERVER
/// shows the rows the sessions read and wrote, and when the last call
/// ended.
#[test]
fn a_server_counts_the_bytes_of_its_connections() {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[]);
    let mut owner = server.connect("OWNER");
    let mut other = server.connect("X");
    other.query("INSERT INTO T VALUES (1), (2)").unwrap();
    other.query("COMMIT").unwrap();
    let of_other = "SELECT BYTES_RECEIVED, BYTES_SENT FROM INFORMATION_SCHEMA.CONNECTIONS WHERE USER_NAME = 'X'";
    let first = numbers(&rows(&owner.query(of_other).unwrap()));
    assert!(first.len() == 2 && first.iter().all(|&n| n > 0), "{first:?}");
    other.query("SELECT K FROM T").unwrap();
    let second = numbers(&rows(&owner.query(of_other).unwrap()));
    assert!(second[0] > first[0] && second[1] > first[1], "{first:?} then {second:?}");
    let summed = "SELECT BYTES_RECEIVED, BYTES_SENT, ROWS_WRITTEN, CASE WHEN ROWS_READ > 0 THEN 1 ELSE 0 END, \
                  CASE WHEN LAST_STATEMENT_ENDED IS NULL THEN 0 ELSE 1 END FROM INFORMATION_SCHEMA.SERVER";
    let sums = numbers(&rows(&owner.query(summed).unwrap()));
    assert_eq!(sums[2..], [2, 1, 1], "two rows written, some read, a call ended");
    assert!(sums[0] >= second[0] && sums[1] >= second[1], "the sum holds the connection's {sums:?}");
    other.terminate().unwrap();
    let others = "SELECT S.BYTES_RECEIVED - C.BYTES_RECEIVED, S.BYTES_SENT - C.BYTES_SENT \
                  FROM INFORMATION_SCHEMA.SERVER S, INFORMATION_SCHEMA.CONNECTIONS C";
    let closed = numbers(&rows(&owner.query(others).unwrap()));
    assert!(closed[0] >= second[0] && closed[1] >= second[1], "the closed connection's bytes kept {closed:?}");
}

/// The numbers of the first row of `rows`, none without one.
fn numbers(rows: &[String]) -> Vec<u64> {
    rows.first().map(|r| r.split(',').map(|n| n.parse().unwrap()).collect()).unwrap_or_default()
}

/// Verifies: [DESIGN] RULES.md D3055, D3522. INFORMATION_SCHEMA.SERVER
/// shows the owner the node's BACKUP.TARGETS as it holds as the row is
/// read, empty while every target is allowed and the list once the host
/// gives it. A holder of MONITOR sees the row with BACKUP_TARGETS NULL, as
/// SETTINGS shows it the setting, and one holding BACKUP as well sees the
/// list.
/// Another user sees no row. Regression test (R-TEST-7). A holder of
/// MONITOR read where backups may go.
#[test]
fn a_server_shows_the_targets_of_backups() {
    let db = Database::new();
    for user in ["OWNER", "MON", "BAK"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("OWNER").unwrap();
    let granting = db.session("OWNER");
    granting.run("GRANT MONITOR TO mon").unwrap();
    granting.run("GRANT MONITOR, BACKUP TO bak").unwrap();
    granting.commit().unwrap();
    let server = start(&db, &[]);
    let (mut owner, mut other) = (server.connect("OWNER"), server.connect("X"));
    let shown = "SELECT COALESCE('[' || BACKUP_TARGETS || ']', '-') FROM INFORMATION_SCHEMA.SERVER";
    assert_eq!(rows(&owner.query(shown).unwrap()), ["[]"], "every target allowed");
    db.set_setting("BACKUP.TARGETS", &Value::Char("/srv/backups; memory:kept".into())).unwrap();
    assert_eq!(rows(&owner.query(shown).unwrap()), ["[/srv/backups; memory:kept]"], "as it holds now");
    assert_eq!(rows(&server.connect("BAK").query(shown).unwrap()), ["[/srv/backups; memory:kept]"], "a holder of BACKUP");
    assert_eq!(rows(&server.connect("MON").query(shown).unwrap()), ["-"], "a holder of MONITOR");
    assert_eq!(rows(&other.query(shown).unwrap()), Vec::<String>::new(), "not the owner");
}

/// Verifies: [EXTENSION] RULES.md D3570. INFORMATION_SCHEMA.SERVER shows
/// the database's owner the CPU time its own threads spent, which grows as
/// a connection's statements run on its home, where the system tells a
/// thread's CPU time, and is null where it does not. A user that may not
/// monitor sees no row.
#[test]
fn a_server_shows_the_cpu_its_database_spent() {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[]);
    let mut owner = server.connect("OWNER");
    let mut other = server.connect("X");
    let cpu = "SELECT COALESCE(CPU_MICROS, -1) FROM INFORMATION_SCHEMA.SERVER";
    let read =
        |c: &mut connection::Connection<std::net::TcpStream>| rows(&c.query(cpu).unwrap()).first().map(|n| n.parse::<i64>().unwrap());
    let before = read(&mut owner).unwrap();
    other.query("INSERT INTO T SELECT A.K FROM (VALUES (1), (2), (3), (4), (5), (6), (7), (8)) AS A (K)").unwrap();
    other.query("SELECT COUNT(*) FROM T A, T B, T C, T D, T E").unwrap();
    let after = read(&mut owner).unwrap();
    if cfg!(target_os = "linux") {
        assert!(before >= 0 && after > before, "{before} {after}");
    } else {
        assert_eq!((before, after), (-1, -1), "not known");
    }
    assert_eq!(read(&mut other), None, "not the owner's");
}

/// Verifies: [DESIGN] RULES.md D3708. INFORMATION_SCHEMA.SERVER shows the
/// owner the soft limit of open files the server's process holds, as the
/// system tells it as the row is read, and null where it tells none.
#[test]
fn a_server_shows_its_limit_of_open_files() {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    let server = start(&db, &[]);
    let mut owner = server.connect("OWNER");
    let shown = rows(&owner.query("SELECT COALESCE(OPEN_FILES_LIMIT, -1) FROM INFORMATION_SCHEMA.SERVER").unwrap());
    let held = turborel_os::open_files().ok().and_then(|limits| limits.soft.finite());
    assert_eq!(shown, [held.map_or("-1".to_owned(), |n| n.to_string())]);
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        assert!(held.is_some(), "told here");
    }
}

/// Verifies: [DESIGN] RULES.md D3541, D3542. INFORMATION_SCHEMA.SERVER
/// shows the owner of a database kept on a store that it holds its claim,
/// HOLDING, and what the store counted, the objects put and listed and the
/// bytes put among them. Off a store each of those columns is NULL.
#[test]
fn a_server_shows_its_stores_claim_and_counts() {
    let owned = |db: &Database| {
        db.create_user("OWNER", b"x").unwrap();
        db.set_owner("OWNER").unwrap();
    };
    let store: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:shown"));
    let options = StoreOptions { cache_bytes: 1 << 20, local: Arc::new(MemoryFileSystem::new()), budget: None };
    let fs: Arc<dyn FileSystem> = Arc::new(StoreFileSystem::new(store, options).unwrap());
    let db = Database::new();
    db.open_files(&fs, std::path::Path::new("/db"), &OpenOptions::default()).unwrap();
    owned(&db);
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[]);
    let shown = "SELECT COALESCE(STORE_STATE, 'NONE'), \
                 CASE WHEN STORE_PUTS > 0 AND STORE_BYTES_PUT > 0 AND STORE_LISTS > 0 AND STORE_CACHE_BYTES >= 0 \
                      AND STORE_GETS >= 0 AND STORE_DELETES >= 0 AND STORE_CACHE_HITS >= 0 AND STORE_CACHE_MISSES >= 0 \
                      THEN 'COUNTED' ELSE 'MISSING' END FROM INFORMATION_SCHEMA.SERVER";
    assert_eq!(rows(&server.connect("OWNER").query(shown).unwrap()), ["HOLDING,COUNTED"]);
    let plain = Database::new();
    owned(&plain);
    let off = start(&plain, &[]);
    assert_eq!(rows(&off.connect("OWNER").query(shown).unwrap()), ["NONE,MISSING"], "off a store");
}
