//! A quantized graph index loaded whole (RULES.md D1584, D1567). An HNSW
//! load whose quantizer trains, on one thread or spread over four, and a
//! DiskANN load of product codes on four, log what makes a copy's graph
//! and codebook the primary's. A follower and a recovery of a crash hold
//! the same fingerprint, which covers the trained state, and answer alike.

use std::sync::Arc;

use turborel::db::{Database, Opened};
use turborel::log::{Log, Lsn, MemoryLog};

use super::{answers, filled, following_by_hand, insert, open, replayed};
use crate::common::Scratch;

/// Each load, its method, its options and its threads.
const LOADS: [(&str, &str, i64); 3] = [
    ("hnsw", "HNSW.QUANTIZER = PQ, HNSW.PQ_BYTES = 4", 1),
    ("hnsw", "HNSW.QUANTIZER = PQ, HNSW.PQ_BYTES = 4", 4),
    ("diskann", "DISKANN.QUANTIZER = PQ, DISKANN.PQ_BYTES = 4", 4),
];

/// Index T_V of `method` and `options` loaded whole on S.T's rows in `db`,
/// then more rows inserted through it.
fn loaded(db: &Database, (method, options): (&str, &str)) {
    let s = db.session("S");
    s.run(&format!("CREATE INDEX T_V ON T (V) USING {method} WITH ({options})")).unwrap();
    s.commit().unwrap();
    insert(&s, (5_000, 5_200));
    db.maintain().unwrap();
}

/// Verifies: [DESIGN] RULES.md D1584, D1567. Of each quantized load, two
/// databases following the primary's log hold its fingerprint, trained
/// state with its graph, and answer as it does.
#[test]
fn followers_hold_a_quantized_load() {
    for (method, options, degree) in LOADS {
        let log = Arc::new(MemoryLog::new());
        let primary = Database::new();
        primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
        filled(&primary, degree);
        loaded(&primary, (method, options));
        let stamp = primary.linked_stamp("T_V").unwrap();
        assert!(stamp.1.is_some(), "{method} {degree}: {stamp:?}");
        let (a, b) = (following_by_hand(), following_by_hand());
        replayed(&a, &log, Lsn(0));
        replayed(&b, &log, Lsn(0));
        assert_eq!((a.linked_stamp("T_V").unwrap().1, b.linked_stamp("T_V").unwrap().1), (stamp.1, stamp.1), "{method} {degree}");
        assert_eq!(answers(&a), answers(&primary), "{method} {degree}");
    }
}

/// Verifies: [DESIGN] RULES.md D1584, D25. Of each quantized load, a
/// database crashed after it, recovered by the replay of its log, holds
/// the fingerprint it held and answers alike.
#[test]
fn recovery_holds_a_quantized_load() {
    for (method, options, degree) in LOADS {
        let scratch = Scratch::new(&format!("linked-loaded-{method}-{degree}"));
        let dir = scratch.path("db");
        let (crashed, _) = open(&dir);
        filled(&crashed, degree);
        loaded(&crashed, (method, options));
        let (stamp, found) = (crashed.linked_stamp("T_V").unwrap(), answers(&crashed));
        let (db, opened) = open(&dir);
        assert!(matches!(opened, Opened::Recovered(_)), "{method} {degree}: {opened:?}");
        assert_eq!(db.linked_stamp("T_V").unwrap().1, stamp.1, "{method} {degree}");
        assert_eq!(answers(&db), found, "{method} {degree}");
        drop(crashed);
    }
}
