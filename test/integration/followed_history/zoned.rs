//! A following database keeps the zones of the rows its replay writes from
//! the first, so its first scan told a condition passes by the zones its
//! primary's does once summed up (RULES.md D31, D868, D1502).

use std::sync::Arc;

use turborel::log::{Lsn, MemoryLog};

use super::{following, primary, records, replay};
use crate::common::{rows, scanned};
use crate::replicated_state::committed;

/// The rows of Z, about twenty zones of them.
const ROWS: usize = 20_000;

/// The bound under which a few values of V fall, a hundredth of the rows.
const FEW: usize = 200;

/// Verifies: [DESIGN] RULES.md D31, D868, D1502. A table of 20,000 rows,
/// read by a scan told V < 0, which no row holds. The primary's first such
/// scan warms the table, and once its maintenance has summed its zones up
/// such a scan reads no row. A following database that replayed every
/// write reads no row in its first such scan, before any maintenance, as
/// its replay kept every zone. One whose replay left the table cold reads
/// every row. A scan of the rows below a hundredth of V reads as many rows
/// on both.
#[test]
fn a_following_database_passes_by_the_zones_its_primary_does() {
    let log = Arc::new(MemoryLog::new());
    let db = primary(&log);
    committed(&db, &["CREATE TABLE Z (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)"]);
    for first in (0..ROWS).step_by(2_000) {
        let values: Vec<String> = (first..first + 2_000).map(|k| format!("({k}, {})", (37 * k) % ROWS)).collect();
        committed(&db, &[&format!("INSERT INTO Z VALUES {}", values.join(", "))]);
    }
    let standby = following();
    replay(&standby, &records(&*log, Lsn(0)));
    let last = format!("SELECT V FROM Z WHERE K = {}", ROWS - 1);
    assert_eq!(rows(&standby.session("APP"), &last), rows(&db.session("APP"), &last), "every row replayed");
    let (none, few) = ("SELECT K FROM Z WHERE V < 0", format!("SELECT K FROM Z WHERE V < {}", FEW));
    assert_eq!(scanned(&db.session("APP"), none), ROWS, "the primary's first scan warms its table");
    db.maintain().unwrap();
    let read = scanned(&db.session("APP"), none);
    assert_eq!(read, 0, "the primary's scan passes every zone by");
    assert_eq!(scanned(&standby.session("APP"), none), read, "the backup's first scan passes by the zones its primary's does");
    assert_eq!(scanned(&standby.session("APP"), &few), scanned(&db.session("APP"), &few), "a range reads as many rows on both");
}
