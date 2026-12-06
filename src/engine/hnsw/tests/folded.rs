//! A checkpoint's fold of the change log into a new image (RULES.md
//! D2753). An open after it replays only what came after, a crash amid it
//! leaves the old image and log whole, and a save meanwhile gives it up.

use super::super::chain::{Reader as ChainReader, Writer as ChainWriter};
use super::super::fold::{NODE_DELTAS, SAVE_NODES};
use super::super::image;
use super::super::log::REPLAYED;
use super::*;
use crate::db::{Database, OpenOptions, Opened};
use crate::disk::io::FileSystem;
use crate::sync::{lock, read};
use crate::threads::JobPolicy;
use crate::value::{Decimal, Value};

/// `hnsw`'s pages opened again, as a database opens them after a crash,
/// and the deltas of the log the open replayed.
fn reopened(hnsw: &Hnsw, budget: &Arc<MemoryBudget>) -> (Hnsw, u64) {
    let (pool, file) = log::pages(hnsw);
    REPLAYED.with(|r| r.set(0));
    let again = Hnsw::open(pool, (file, hnsw.meta()), &config(hnsw.dims()), (euclidean(), None), budget).unwrap();
    (again, REPLAYED.with(std::cell::Cell::get))
}

/// Verifies: [DESIGN] D2753. A fold writes its image as of its mark and
/// names it only once published. Inserts and a remove made after it go to
/// the old log, so opened before the publish, as after a crash amid the
/// fold, the index replays the old log whole and answers as the live one.
/// Opened after the publish, it replays only the deltas logged after the
/// mark, and answers the same. An index created writes an image of
/// sequence 0, so its log holds every delta its sequence counts.
#[test]
fn a_crash_amid_a_fold_leaves_the_old_image_and_log() {
    let dims = 8;
    let flat = clustered(400, dims, 5, 29);
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let hnsw = Hnsw::create(pool, file, &config(dims), (euclidean(), None), &budget).unwrap();
    for (i, v) in flat.chunks_exact(dims).enumerate().take(300) {
        hnsw.insert(v, row(i)).unwrap();
    }
    assert!(hnsw.fold_due(), "the deltas of 300 inserts over 300 nodes");
    let folded = hnsw.fold_written().unwrap();
    let marked = hnsw.structure_seq();
    for (i, v) in flat.chunks_exact(dims).enumerate().skip(300) {
        hnsw.insert(v, row(i)).unwrap();
    }
    hnsw.remove(&flat[..dims], 0).unwrap();
    let (crashed, whole) = reopened(&hnsw, &budget);
    assert_eq!(whole, hnsw.structure_seq(), "the old log, whole");
    assert_eq!(answers(&crashed, dims), answers(&hnsw, dims));
    drop(crashed);
    hnsw.publish(folded).unwrap();
    let (again, after) = reopened(&hnsw, &budget);
    assert_eq!(after, hnsw.structure_seq().saturating_sub(marked), "the deltas after the mark alone");
    assert_eq!(again.counts().unwrap(), (399, 1));
    assert_eq!(answers(&again, dims), answers(&hnsw, dims));
}

/// Verifies: [DESIGN] D2753. A fold's image holds each count as of its
/// mark though a remove changes it as the image is written, so the
/// remove, which the log holds after the mark, is replayed over it once.
#[test]
fn a_fold_images_the_counts_of_its_mark() {
    let dims = 8;
    let flat = clustered(50, dims, 5, 37);
    let (hnsw, _budget) = built(&flat, dims, None);
    let (pool, file) = log::pages(&hnsw);
    let graph = read(&hnsw.inner.graph).unwrap();
    let frozen = image::Frozen::copied(&graph);
    hnsw.remove(&flat[..dims], 0).unwrap();
    let mut w = ChainWriter::new(&pool, file).unwrap();
    image::write(&graph, (&[], 0), &frozen, &mut w).unwrap();
    let (head, _) = w.finish().unwrap();
    let shape = image::Shape { dims, m: (graph.m, graph.m0), quantizer: None };
    let (imaged, _) = image::read(&mut ChainReader::new(&pool, file, head).unwrap(), &shape, &mut |_| Ok(())).unwrap();
    assert_eq!((graph.count_of(0), imaged.count_of(0)), (0, 1));
}

/// Verifies: [DESIGN] D2753. A save between a fold's mark and its publish
/// frees the log the fold marked, so the fold is given up, and the save's
/// image and empty log stand.
#[test]
fn a_save_amid_a_fold_gives_it_up() {
    let dims = 8;
    let flat = clustered(200, dims, 5, 31);
    let (hnsw, budget) = built(&flat, dims, None);
    let folded = hnsw.fold_written().unwrap();
    hnsw.insert(&flat[..dims], 1_000).unwrap();
    hnsw.save().unwrap();
    hnsw.publish(folded).unwrap();
    let (again, replayed) = reopened(&hnsw, &budget);
    assert_eq!(replayed, 0);
    assert_eq!(again.counts().unwrap(), (201, 0));
    assert_eq!(answers(&again, dims), answers(&hnsw, dims));
}

/// Verifies: [DESIGN] D2753, D1584. An open counts the log it replays in
/// deltas, as a writer counts what it logs, so a fold after it leaves the
/// deltas logged past its mark, and the next open replays those alone.
/// Regression test (R-TEST-7). An open counted the log's records, each a
/// run of deltas, so a fold's due and what it left were reckoned in two
/// units.
#[test]
fn an_open_counts_its_log_in_deltas_and_a_fold_after_leaves_those_past_its_mark() {
    let dims = 8;
    let flat = clustered(260, dims, 5, 41);
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let hnsw = Hnsw::create(pool, file, &config(dims), (euclidean(), None), &budget).unwrap();
    for (i, v) in flat.chunks_exact(dims).enumerate().take(200) {
        hnsw.insert(v, row(i)).unwrap();
    }
    let (again, replayed) = reopened(&hnsw, &budget);
    drop(hnsw);
    assert_eq!(replayed, again.structure_seq(), "every delta logged since the image of sequence 0");
    assert_eq!(lock(&again.inner.log).unwrap().1, replayed, "the open counts what it replayed");
    let folded = again.fold_written().unwrap();
    let marked = again.structure_seq();
    for (i, v) in flat.chunks_exact(dims).enumerate().skip(200) {
        again.insert(v, row(i)).unwrap();
    }
    again.publish(folded).unwrap();
    let past = again.structure_seq().saturating_sub(marked);
    assert!(past > 0);
    assert_eq!(lock(&again.inner.log).unwrap().1, past, "the deltas past the mark");
    let (third, after) = reopened(&again, &budget);
    assert_eq!(after, past);
    assert_eq!(answers(&third, dims), answers(&again, dims));
}

/// `n` as a number.
fn number(n: i64) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// A database kept in `fs`, checkpointed only when asked.
fn on_files(fs: &Arc<dyn FileSystem>) -> (Database, Opened) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    let opened = db.open_files(fs, std::path::Path::new("/folded"), &OpenOptions::default()).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_BYTES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_MS", &number(0)).unwrap();
    (db, opened)
}

/// The database of `fs` opened again after a crash, and the deltas of the log
/// replayed as it opened and its HNSW index was first read.
fn reopened_after_crash(fs: &Arc<dyn FileSystem>) -> (Database, u64) {
    REPLAYED.with(|r| r.set(0));
    let (db, opened) = on_files(fs);
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    let contents = Arc::clone(db.snapshot().unwrap().index_of("T_V").unwrap()).contents().unwrap();
    assert!(contents.broken.is_empty(), "{:?}", contents.broken);
    (db, REPLAYED.with(std::cell::Cell::get))
}

/// Inserts rows `from` to `to` of the table and commits.
fn insert(db: &Database, from: u32, to: u32) {
    let s = db.session("S");
    for start in (from..to).step_by(500) {
        let rows: Vec<String> =
            (start..to.min(start.saturating_add(500))).map(|n| format!("({n}, TO_VECTOR('[{n}, 2, 3, 4]', 4, 'FLOAT32'))")).collect();
        s.run(&format!("INSERT INTO T VALUES {}", rows.join(", "))).unwrap();
    }
    s.commit().unwrap();
}

/// The sequence of the index's last delta logged, which counts them.
fn seq(db: &Database) -> u64 {
    db.snapshot().unwrap().index_of("T_V").unwrap().structure_seq().unwrap()
}

/// Whether a log of `deltas` over `nodes` makes a fold due, as
/// `Hnsw::fold_due` reckons it.
fn due(deltas: u64, nodes: u32) -> bool {
    deltas > u64::from(nodes).saturating_add(SAVE_NODES).saturating_mul(NODE_DELTAS)
}

/// Verifies: [DESIGN] D2753, D1497, D1584. A database checkpoints an HNSW
/// index of 4000 rows and stops without closing. Opened again, its index
/// is read with no delta of its log replayed, as the checkpoint folded the
/// log into its image. The open logs a run of the whole graph, as each
/// open that recovered does, so the log then holds the deltas the
/// sequence counted since the image. Rows are inserted one at a time
/// until the log holds half of what makes a fold due, or past it if one
/// row's deltas take it there, as the measured cost of a node of image in
/// deltas sets, and checkpointed. After another crash the open replays
/// the log's deltas alone, or none if they were folded. Then rows are
/// inserted until the log, the deltas replayed among them, makes a fold
/// due, and after a checkpoint and a crash the open replays none, as the
/// open counted what it replayed. Regression test (R-TEST-7). A
/// checkpoint left the log to a clean close or to maintenance past 4096
/// records, so an open after a crash replayed every insert since, as long
/// as building the graph.
#[test]
fn an_open_after_a_checkpoint_replays_only_the_deltas_it_did_not_fold() {
    const ROWS: u32 = 4_000;
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (built, _) = on_files(&fs);
    built.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (N INTEGER, V VECTOR(4, FLOAT32))").unwrap();
    let s = built.session("S");
    s.run("CREATE INDEX T_V ON T (V) USING hnsw WITH (HNSW.M = 4, HNSW.EF_CONSTRUCTION = 8)").unwrap();
    s.commit().unwrap();
    drop(s);
    insert(&built, 0, ROWS);
    built.checkpoint().unwrap();
    // The fold's image is of the sequence the last delta logged had.
    let mut imaged = seq(&built);
    drop(built);
    let (first, folded) = reopened_after_crash(&fs);
    assert_eq!(folded, 0, "the checkpoint folded its log");
    let mut nodes = ROWS;
    let few = loop {
        let logged = seq(&first).saturating_sub(imaged);
        if due(logged.saturating_mul(2), nodes) {
            break logged;
        }
        insert(&first, nodes, nodes.saturating_add(1));
        nodes = nodes.saturating_add(1);
    };
    first.checkpoint().unwrap();
    let expected = if due(few, nodes) {
        imaged = seq(&first);
        0
    } else {
        few
    };
    drop(first);
    let (second, unfolded) = reopened_after_crash(&fs);
    assert_eq!(unfolded, expected, "the deltas the second checkpoint did not fold");
    while !due(seq(&second).saturating_sub(imaged), nodes) {
        insert(&second, nodes, nodes.saturating_add(1));
        nodes = nodes.saturating_add(1);
    }
    second.checkpoint().unwrap();
    drop(second);
    let (third, left) = reopened_after_crash(&fs);
    assert_eq!(left, 0, "the deltas the open replayed count toward the fold");
    drop(third);
}
