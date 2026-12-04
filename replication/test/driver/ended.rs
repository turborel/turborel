//! A sync of a record a service ended left in doubt fails as a connection
//! lost, even once the log no longer reaches its position (RULES.md D2792).

use std::sync::Arc;

use turborel::error::{Code, SqlState};
use turborel::log::Lsn;
use turborel_replication::{Output, Role};

use super::{Counted, Told, scripted};

/// Verifies: [DESIGN] RULES.md D25, D1618, D2792. A primary's record not
/// committed as its service ends, and then taken from its log by the view
/// that followed, is synced. The sync fails as a connection lost (SQLSTATE
/// 08006), so its client connects again and tries once more. Regression
/// test (R-TEST-7). It failed as a misuse, the log having no such position
/// yet, which a client takes for a fault of its own and does not try
/// again.
#[test]
fn a_sync_of_a_record_a_later_view_took_is_a_connection_lost() {
    let told = Arc::new(Told::default());
    let standby = Counted::default();
    let outputs = vec![
        Output::Role(Role::Primary { view: 1_u64 }),
        Output::Persist { at: Lsn(1_u64), record: b"r".as_slice().into() },
        Output::Role(Role::Backup),
        Output::Truncate { after: Lsn(0_u64) },
        Output::PersistState(Vec::new()),
    ];
    let driver = scripted(outputs, &told);
    for _ in 0_u32..5_u32 {
        driver.turn(&standby).unwrap();
    }
    assert!(driver.failed().is_none());
    let synced = driver.log().sync(Lsn(1_u64)).err().map(|e| (e.code, e.state));
    assert_eq!(synced, Some((Code::Connection, Some(SqlState::CONNECTION_FAILURE))));
}
