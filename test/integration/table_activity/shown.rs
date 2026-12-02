//! Who sees which table's counts, that reading them gathers no
//! statistics, and a column store's counts of its groups.

use super::{counts, owned};
use crate::common::rows;

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §21.1]; RULES.md D2680, D520.
/// A table's counts are shown as TABLE_STATISTICS shows it: to the owner,
/// to a user holding a privilege on it, and to a holder of MONITOR, every
/// one. The pairs (owner, privilege, role) are (yes, -, -), (no, none,
/// none), (no, SELECT on U, none), (no, none, MONITOR).
#[test]
fn a_user_sees_the_counts_of_the_tables_it_holds_a_privilege_on() {
    let (db, _clock) = owned();
    db.create_user("Y", b"x").unwrap();
    let tables = "SELECT TABLE_NAME FROM INFORMATION_SCHEMA.TABLE_ACTIVITY WHERE TABLE_SCHEMA = 'X' ORDER BY TABLE_NAME";
    assert_eq!(rows(&db.session("OWNER"), tables).unwrap(), ["T", "U"]);
    let y = db.session("Y");
    assert_eq!(rows(&y, tables).unwrap(), Vec::<String>::new(), "no privilege");
    let x = db.session("X");
    x.run("GRANT SELECT ON U TO Y").unwrap();
    x.commit().unwrap();
    assert_eq!(rows(&y, tables).unwrap(), ["U"], "the table granted");
    let owner = db.session("OWNER");
    owner.run("CREATE ROLE MONITOR").unwrap();
    owner.run("GRANT MONITOR TO Y").unwrap();
    owner.commit().unwrap();
    assert_eq!(rows(&y, tables).unwrap(), ["T", "U"], "MONITOR shows them all");
}

/// Verifies: [EXTENSION] RULES.md D2680. Reading the counts gathers no
/// statistics and asks for none. A table only written, its statistics
/// never read, is read in TABLE_ACTIVITY by a transaction that then ends,
/// and the background work then done gathers nothing, so COLUMN_STATISTICS
/// shows them not gathered. That read of COLUMN_STATISTICS asks for them,
/// and once its transaction ends the next background work gathers them,
/// so it would have gathered them had TABLE_ACTIVITY asked.
#[test]
fn reading_the_counts_gathers_no_statistics() {
    let (db, _clock) = owned();
    let x = db.session("X");
    x.run("CREATE TABLE Q (K INTEGER)").unwrap();
    let values: Vec<String> = (0..100).map(|k| format!("({k})")).collect();
    x.run(&format!("INSERT INTO Q VALUES {}", values.join(", "))).unwrap();
    x.commit().unwrap();
    db.run_due().unwrap();
    let owner = db.session("OWNER");
    let activity = "SELECT ROWS_INSERTED FROM INFORMATION_SCHEMA.TABLE_ACTIVITY WHERE TABLE_NAME = 'Q'";
    assert_eq!(rows(&owner, activity).unwrap(), ["100"]);
    owner.commit().unwrap();
    db.run_due().unwrap();
    let gathered = "SELECT GATHERED IS NULL FROM INFORMATION_SCHEMA.COLUMN_STATISTICS WHERE TABLE_NAME = 'Q'";
    assert_eq!(rows(&owner, gathered).unwrap(), ["TRUE"], "read in TABLE_ACTIVITY, none gathered");
    owner.commit().unwrap();
    db.run_due().unwrap();
    assert_eq!(rows(&owner, gathered).unwrap(), ["FALSE"], "asked for, gathered");
}

/// Verifies: [EXTENSION] RULES.md D2682. A column store table counts the
/// rows its freezes moved into groups, and the groups its scans read and
/// passed over by their summaries; a table of the row store shows those
/// NULL. G's 4,096 rows freeze into two groups of 2,048, and a scan for K
/// past 3,000 reads the second and passes over the first. Its rows read
/// are those its batches gave the filter.
#[test]
fn a_column_store_counts_its_groups() {
    let (db, _clock) = owned();
    let x = db.session("X");
    x.run("CREATE TABLE G (K INTEGER, S VARCHAR(10)) USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 2048)").unwrap();
    for first in [0, 2048] {
        let values: Vec<String> = (first..first + 2048).map(|k| format!("({k}, 's{}')", k % 3)).collect();
        x.run(&format!("INSERT INTO G VALUES {}", values.join(", "))).unwrap();
    }
    x.commit().unwrap();
    let groups = "SELECT TABLE_NAME, GROUPS_READ, GROUPS_SKIPPED, ROWS_FROZEN FROM INFORMATION_SCHEMA.TABLE_ACTIVITY \
                  WHERE TABLE_SCHEMA = 'X' AND TABLE_NAME IN ('G', 'U') ORDER BY TABLE_NAME";
    let owner = db.session("OWNER");
    assert_eq!(rows(&owner, groups).unwrap(), ["G,0,0,0", "U,NULL,NULL,NULL"], "in its tree, nothing frozen");
    db.maintain().unwrap();
    assert_eq!(rows(&owner, groups).unwrap(), ["G,0,0,4096", "U,NULL,NULL,NULL"], "frozen");
    let before = counts(&db, "G");
    assert_eq!(rows(&x, "SELECT COUNT(S) FROM G WHERE K >= 3000").unwrap(), ["1096"]);
    assert_eq!(rows(&owner, groups).unwrap(), ["G,1,1,4096", "U,NULL,NULL,NULL"], "one read, one passed over");
    let after = counts(&db, "G");
    assert_eq!((after[0] - before[0], after[2]), (1, 4096), "one scan, the rows inserted as rows");
    assert!(after[1] - before[1] <= 2048, "no more than the group read: {before:?} {after:?}");
}
