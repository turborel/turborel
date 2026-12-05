//! Two openers of one store, and the claim the older loses (RULES.md
//! D3540, D3541, D3542). The older learns it is fenced as its commit finds
//! its manifest taken, or by its look at the store while it commits
//! nothing, and from then on refuses every statement, reads too.

use std::time::{Duration, Instant};

use turborel::db::{Database, StoreState};
use turborel::diagnostics::Event;
use turborel::error::{Code, SqlState};
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use super::{fs_of, opened, store_at};
use crate::common::{Kept, Scratch};
use crate::database::rows;
use crate::logs::{define_kept, fill_kept};

/// The refusal of a fenced database's statement.
const FENCED_OUT: Option<(Code, SqlState)> = Some((Code::TransactionState, SqlState::FENCED));

/// How `sql`, run by `s`, failed, none if it ran. A query is read through
/// a cursor to its end.
fn refusal(s: &turborel::db::Session, sql: &str) -> Option<(Code, SqlState)> {
    let ran = if sql.starts_with("SELECT") {
        s.open_cursor(sql).and_then(|mut c| {
            while c.fetch()?.is_some() {}
            Ok(())
        })
    } else {
        s.run(sql).map(drop)
    };
    ran.err().map(|e| (e.code, e.sqlstate()))
}

/// The `fenced` events `kept` took since it was last asked.
fn told(kept: &Kept) -> usize {
    kept.events().iter().filter(|e| matches!(e, Event::Fenced)).count()
}

/// `first`, on `store` at `dir`, filled, its events kept in `kept`.
fn first_of(store: &std::sync::Arc<dyn turborel::backup::BackupTarget>, dir: &std::path::Path, kept: &Kept) -> Database {
    let first = opened(&fs_of(store), dir);
    first.set_diagnostics(Box::new(kept.clone())).unwrap();
    define_kept(&first);
    fill_kept(&first);
    first
}

/// Verifies: [DESIGN] RULES.md D3541, D1534, a fixed defect. A store
/// opened by a second opener fences the first. The first's commit after
/// is in doubt, SQLCODE -922 and SQLSTATE 08007, as the store refused its
/// manifest, and from then on every statement of every session of the
/// first is refused with SQLCODE -917 and SQLSTATE TBS01, a read as a
/// write. It tells `fenced` once, and shows its store state FENCED where
/// it showed HOLDING. Before the fix the first went on answering reads
/// from its cache, and this failed.
#[test]
fn a_fenced_opener_refuses_reads_and_writes_after_its_commit() {
    let scratch = Scratch::new("store-claim-commit");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let kept = Kept::default();
    let first = first_of(&store, &dir, &kept);
    // Its own look waits on the program, so the commit finds the fence.
    first.set_job_policy(JobPolicy::Manual).unwrap();
    assert_eq!(first.counted().store_state, Some(StoreState::Holding));
    let writer = first.session("APP");
    let second = opened(&fs_of(&store), &dir);
    writer.run("INSERT INTO T VALUES (9000, 'late', 1)").unwrap();
    let commit = writer.commit().err().map(|e| (e.code, e.sqlstate()));
    assert_eq!(commit, Some((Code::InDoubt, SqlState::TRANSACTION_RESOLUTION_UNKNOWN)), "the commit that found the fence");
    assert_eq!(refusal(&writer, "SELECT COUNT(*) FROM T"), FENCED_OUT, "its session reads nothing");
    let other = first.session("APP");
    assert_eq!(refusal(&other, "SELECT COUNT(*) FROM T"), FENCED_OUT, "a read");
    assert_eq!(refusal(&other, "INSERT INTO T VALUES (9001, 'x', 1)"), FENCED_OUT, "a write");
    assert_eq!(first.counted().store_state, Some(StoreState::Fenced));
    assert_eq!(told(&kept), 1, "told once");
    assert_eq!(rows(&second.session("APP"), "SELECT COUNT(*) FROM T WHERE K = 9000"), Ok(vec!["0".to_owned()]), "the newer serves");
}

/// Verifies: [DESIGN] RULES.md D3540, D3541. A first opener that commits
/// nothing learns it is fenced by its job `turborel-fence`, which looks at
/// the store each STORAGE.FENCE_CHECK_MS, here 10 ms. It serves reads
/// until then and refuses them with SQLSTATE TBS01 from then on, and tells
/// `fenced` once. The wait is bounded only to turn a hang into a failure.
#[test]
fn an_idle_opener_learns_it_is_fenced_by_its_look() {
    let scratch = Scratch::new("store-claim-idle");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let kept = Kept::default();
    let first = first_of(&store, &dir, &kept);
    first.set_setting("STORAGE.FENCE_CHECK_MS", &Value::Exact(Decimal::new(10, 0))).unwrap();
    let reader = first.session("APP");
    assert_eq!(refusal(&reader, "SELECT COUNT(*) FROM T"), None, "it holds the claim");
    let _second = opened(&fs_of(&store), &dir);
    let began = Instant::now();
    let mut refused = refusal(&reader, "SELECT COUNT(*) FROM T");
    while refused.is_none() && began.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(5));
        refused = refusal(&reader, "SELECT COUNT(*) FROM T");
    }
    assert_eq!(refused, FENCED_OUT);
    assert_eq!(told(&kept), 1, "told once");
    assert_eq!(first.counted().store_state, Some(StoreState::Fenced));
}

/// Verifies: [DESIGN] RULES.md D3541, D3542. A database off a store
/// shows no store state and no store counts; one on a store shows it holds
/// its claim, and counts the objects it put and listed and the bytes put.
#[test]
fn a_database_shows_its_store_state_and_counts() {
    let scratch = Scratch::new("store-claim-counts");
    let store = store_at(&scratch, "store");
    let plain = Database::new();
    assert_eq!((plain.counted().store_state, plain.counted().store), (None, None), "off a store");
    let on = first_of(&store, &scratch.path("db"), &Kept::default());
    let counted = on.counted();
    assert_eq!(counted.store_state, Some(StoreState::Holding));
    let store = counted.store.unwrap();
    assert!(store.puts > 0 && store.bytes_put > 0 && store.lists > 0, "{store:?}");
}
