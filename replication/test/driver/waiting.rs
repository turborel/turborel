//! A primary whose database holds less than the log it took over waits
//! to serve, and is promoted once a delivery gives it the rest (RULES.md
//! D3804).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use turborel::log::Lsn;
use turborel_replication::{Output, Role};

use super::{Counted, Told, scripted};

/// Verifies: [DESIGN] RULES.md D3804. A replica made primary while its
/// database holds less than the log it took over waits to serve, and once
/// a delivery gives its database the rest it is promoted, told as serving,
/// with no install between. Regression test (R-TEST-7): the promotion
/// failed the driver (SQLCODE -910), and nothing asked it again.
#[test]
fn a_primary_waiting_for_its_log_serves_once_a_delivery_gives_it() {
    let told = Arc::new(Told::default());
    let standby = Counted::default();
    let record = b"r".as_slice();
    let driver = scripted(
        vec![
            Output::Persist { at: Lsn(1_u64), record: record.into() },
            Output::Role(Role::Primary { view: 1_u64 }),
            Output::Deliver { through: Lsn(1_u64) },
        ],
        &told,
    );
    driver.turn(&standby).unwrap();
    driver.turn(&standby).unwrap();
    assert!(driver.failed().is_none(), "{:?}", driver.failed());
    assert_eq!(driver.serving(), None, "its database lacks the log, so it waits");
    assert_eq!(standby.0.load(Ordering::SeqCst), 0_u64, "neither given nor promoted yet");
    driver.turn(&standby).unwrap();
    assert!(driver.failed().is_none(), "{:?}", driver.failed());
    assert_eq!(standby.0.load(Ordering::SeqCst), 2_u64, "given the record, then promoted");
    assert_eq!(driver.serving(), Some(1_u64));
    assert!(told.0.lock().unwrap().iter().any(|t| t == "serving 1"), "told as serving");
}
