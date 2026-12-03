//! An index trained as it is built (RULES.md D1565, D1580, D1584). A
//! build beside writers on a table that holds enough rows trains on the
//! fill's workers before its definition is logged: an IVF index its
//! centroids, and an HNSW or DiskANN index that keeps codes its codebook.
//! So the primary and every database following its log hold it trained,
//! by one fingerprint, before any write or maintenance.

use std::sync::Arc;

use turborel::db::Database;
use turborel::log::{Log, Lsn, MemoryLog};

use super::{answers, filled, following_by_hand, replayed};

/// Each method and its options, each trained at fewer rows than S.T holds.
const BUILDS: [(&str, &str); 3] = [
    ("ivf", "IVF.METRIC = EUCLIDEAN"),
    ("hnsw", "HNSW.QUANTIZER = PQ, HNSW.PQ_BYTES = 4, HNSW.TRAIN_AT = 500"),
    ("diskann", "DISKANN.QUANTIZER = PQ, DISKANN.PQ_BYTES = 4, DISKANN.TRAIN_AT = 500"),
];

/// Verifies: [DESIGN] RULES.md D1565, D1580, D1584. Of each method, built
/// on one thread and on four on a table of 1,000 rows, the index is
/// trained as CREATE INDEX ends: the primary's maintenance then has nothing
/// to train and leaves its fingerprint and count of changes as they were,
/// and an IVF index holds more than one list. Two databases following the
/// primary's log hold its fingerprint and answer as it does.
#[test]
fn a_build_on_a_filled_table_trains_on_every_copy() {
    for (method, options) in BUILDS {
        for degree in [1, 4] {
            let log = Arc::new(MemoryLog::new());
            let primary = Database::new();
            primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
            filled(&primary, degree);
            let s = primary.session("S");
            s.run(&format!("CREATE INDEX T_V ON T (V) USING {method} WITH ({options})")).unwrap();
            s.commit().unwrap();
            let stamp = primary.linked_stamp("T_V").unwrap();
            if method == "ivf" {
                let lists = primary.index_lists("T_V").unwrap().unwrap();
                assert!(lists.1.len() > 1, "{method} {degree}: {} lists", lists.1.len());
            }
            let (a, b) = (following_by_hand(), following_by_hand());
            replayed(&a, &log, Lsn(0));
            replayed(&b, &log, Lsn(0));
            assert!(stamp.1.is_some(), "{method} {degree}: {stamp:?}");
            assert_eq!((a.linked_stamp("T_V").unwrap().1, b.linked_stamp("T_V").unwrap().1), (stamp.1, stamp.1), "{method} {degree}");
            assert_eq!(answers(&a), answers(&primary), "{method} {degree}");
            primary.maintain().unwrap();
            assert_eq!(primary.linked_stamp("T_V").unwrap(), stamp, "{method} {degree}: trained in its build");
        }
    }
}
