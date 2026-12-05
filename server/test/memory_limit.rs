//! The memory limit the databases a server serves follow (RULES.md D2963,
//! D2965, D3701), as INFORMATION_SCHEMA.SERVER shows it.

use std::sync::Arc;

use turborel::db::Database;
use turborel::memory::GivenLimit;

use crate::common::{Kept, start};
use crate::databases::{own, serve};

const MIB: usize = 1 << 20;

/// The limit `db` follows, its source, its budget and its pool, as its
/// owner reads them in SERVER, by commas.
fn shown(db: &Database) -> String {
    let session = db.session("OWNER");
    let query = "SELECT MEMORY_LIMIT, MEMORY_LIMIT_SOURCE, MEMORY_BUDGET, POOL_BYTES FROM INFORMATION_SCHEMA.SERVER";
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
