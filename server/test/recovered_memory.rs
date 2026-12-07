//! A replica's memory across restarts under writes (RULES.md D3300 to
//! D3308). Three nodes take rows far larger in all than their memory
//! budget while members are stopped and started again in turn, the
//! primary among them. Each member's log is counted in
//! INFORMATION_SCHEMA.MEMORY_RESERVATIONS, and stays within its derived
//! share of the budget, as checkpoints and retention let it go. Every row
//! committed is held by every member at the end.

use turborel::db::Database;
use turborel::error::Code;
use turborel::log::HELD_LOG_SHARE;
use turborel_replication::driver::LOG_HELD;
use turborel_test_support::database::rows;

use crate::common::Scratch;
use crate::replication::{Node, eventually, holds_key, on_primary, ports, primary, schema_once, start};

/// The budget each member runs with, 32 MiB, so the rows written pass it
/// and the peak its log may reach.
const BUDGET: usize = 32 << 20;
/// The buffer pool each member runs with, 4 MiB, an eighth of the
/// budget, as its default under a container's limit is.
const POOL: usize = 4 << 20;
/// The rounds of a member stopped and started again.
const ROUNDS: u64 = 4;
/// Transactions written in each phase of a round.
const PHASE: u64 = 150;
/// Rows a transaction inserts, as the issue's workload does.
const BATCH: u64 = 10;
/// The characters of each row's filler.
const FILLER: usize = 2000;

/// Gives the group of `nodes` the pool and then the budget, which must
/// hold it, by its owner on its primary, once each member follows it.
fn budgeted(nodes: &[Node]) {
    let first = primary(nodes, "X");
    first.db.create_user("OWNER", b"x").unwrap();
    first.db.set_owner("OWNER").unwrap();
    for sql in [format!("SET DATABASE STORAGE.POOL_BYTES = {POOL}"), format!("SET DATABASE MEMORY.BUDGET_BYTES = {BUDGET}")] {
        on_primary(nodes, |db| db.session("OWNER").run(&sql).map(drop).map_err(|e| e.code));
    }
    assert!(eventually(|| nodes.iter().all(follows)), "each member follows the budget");
}

/// Whether `node` follows the budget.
fn follows(node: &Node) -> bool {
    node.db.memory().is_ok_and(|(limit, _)| limit == BUDGET)
}

/// The bytes `db`'s replica log holds, as MEMORY_RESERVATIONS shows them to its owner,
/// none if no reservation is the log's, or the refusal of a database not
/// open to sessions yet.
fn log_held(db: &Database) -> Result<Option<usize>, Code> {
    let sql = format!("SELECT BYTES FROM INFORMATION_SCHEMA.MEMORY_RESERVATIONS WHERE RESERVED_BY = '{LOG_HELD}'");
    let rows = rows(&db.session("OWNER"), &sql)?;
    Ok(rows.first().and_then(|b| b.parse().ok()))
}

/// Checks the log of each member open to sessions within the peak its
/// share of the budget allows (`HELD_LOG_SHARE`), half the budget, and its
/// reservations within the limit and that peak, as the log alone may pass
/// the limit.
fn within_budget(nodes: &[Node]) {
    let peak = BUDGET.div_euclid(HELD_LOG_SHARE).saturating_mul(8);
    for node in nodes {
        let Ok(held) = log_held(&node.db) else { continue };
        let held = held.expect("the replica's log is counted in MEMORY_RESERVATIONS");
        assert!(held <= peak, "a log of {held} bytes, past {peak}");
        let (limit, reserved) = node.db.memory().unwrap();
        let all = rows(&node.db.session("OWNER"), "SELECT RESERVED_BY, BYTES FROM INFORMATION_SCHEMA.MEMORY_RESERVATIONS");
        assert!(reserved <= limit + peak, "{reserved} reserved of {limit}: {all:?}");
    }
}

/// Writes `PHASE` transactions from key `from` on the primary of `nodes`,
/// checking the budget after each tenth, and gives the next key.
fn written(nodes: &[Node], from: u64) -> u64 {
    let filler = "x".repeat(FILLER);
    let mut next = from;
    for n in 0..PHASE {
        let keys = next;
        on_primary(nodes, |db| {
            let s = db.session("Y");
            if holds_key(&s, "R", keys)? {
                return Ok(());
            }
            for k in keys..keys + BATCH {
                s.run(&format!("INSERT INTO R VALUES ({k}, '{filler}')")).map_err(|e| e.code)?;
            }
            s.commit().map_err(|e| e.code)
        });
        next += BATCH;
        if n % 10 == 0 {
            within_budget(nodes);
        }
    }
    next
}

/// The checkpoints a member started again may take as it catches up. Its
/// share of the budget asks one for each share of the rows written since
/// it was stopped, two phases, and twice that leaves room for each
/// record's bytes beside its filler and a checkpoint come due by time.
/// Counted to the log's end, past what it replayed, one came due after
/// each replay, hundreds a round.
fn checkpoints_allowed() -> usize {
    let rows = usize::try_from(2 * PHASE * BATCH).unwrap();
    rows.saturating_mul(FILLER).div_ceil(BUDGET.div_euclid(HELD_LOG_SHARE)).saturating_mul(2)
}

/// Whether `node` holds `count` rows of R.
fn holds(node: &Node, count: u64) -> bool {
    node.rows("SELECT COUNT(*) FROM R").is_ok_and(|r| r == [count.to_string()])
}

/// Verifies: [DESIGN] RULES.md D3300, D3301, D3306, D3308. Members of a
/// group of three are stopped and started again in turn while rows of
/// several times their budget are written. Each member's log shows in
/// MEMORY_RESERVATIONS, and holds no more than half the budget, the peak
/// its derived share allows, before, during and after each restart. A
/// member started again catches up, and every member holds every row.
/// Without the count no reservation shows the log, and without the share
/// the log holds every row written since the last checkpoint, past the
/// budget. It is the regression test of a member's memory growing past
/// its budget once restarted under writes (RULES.md R-TEST-7). A member
/// started again takes no more checkpoints than its share asks of what it
/// replays (D3306). Without the count to what it replayed, a checkpoint
/// came due after each replay of a member behind, and it fell further
/// behind while the writes went on, the regression test of that too.
#[test]
fn a_member_restarted_under_writes_stays_within_its_budget() {
    let scratch = Scratch::new("recovered_memory");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    budgeted(&nodes);
    on_primary(&nodes, |db| {
        schema_once(db, "Y", "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE R (K INTEGER PRIMARY KEY, F VARCHAR(2000) NOT NULL)")
    });
    let mut next = written(&nodes, 0);
    for round in 0..ROUNDS {
        // The primary in even rounds, a backup in odd ones.
        let primary = nodes.iter().position(Node::serves).unwrap_or(0);
        let at = if round % 2 == 0 { primary } else { (primary + 1) % nodes.len() };
        let me = u32::try_from(at + 1).unwrap();
        let stopped = nodes.remove(at);
        stopped.replica.stop(&stopped.db).unwrap();
        // A member stopped mid-write may hold no state to close on, so its
        // close may fail, as a crash would leave it.
        let _closed = stopped.db.close();
        drop(stopped);
        next = written(&nodes, next);
        let again = start(&scratch, (me, &ports), None, &runtime, false);
        assert!(eventually(|| follows(&again)), "member {me} follows the budget again");
        nodes.insert(at, again);
        next = written(&nodes, next);
        assert!(eventually(|| holds(&nodes[at], next)), "member {me} catches up to {next} rows");
        let taken = nodes[at].kept.of("CheckpointTaken").len();
        assert!(taken <= checkpoints_allowed(), "member {me} took {taken} checkpoints catching up");
        within_budget(&nodes);
    }
    assert!(eventually(|| nodes.iter().all(|n| holds(n, next))), "every member holds every row");
    let counted = |n: &Node| log_held(&n.db).is_ok_and(|held| held.is_some_and(|held| held > FILLER));
    assert!(nodes.iter().all(counted), "each member's records are counted");
    nodes.into_iter().for_each(Node::stop);
}
