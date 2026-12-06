//! A scripted workload's case. The ten tables are loaded anew for each
//! script and thread count, as the measurement box restores them for each,
//! and the script's terminals run on the harness. Beside the rate of events
//! go their cost, the failures by SQLCODE, and each statement's rows, as
//! the database's statement statistics count them.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::Duration;

use turborel::db::Database;

use crate::client::{Connect, Failed};
use crate::harness::{Bench, Case, note};
use crate::measure::{Totals, hint_shares, hints, on_threads, statement_rows, statements};
use crate::scripted::{SCRIPTS, Script, Terminal};
use crate::scripted_load;

/// The user, and schema, the workloads run as.
pub const USER: &str = "SBTEST";

/// Creates the schema in `db` and loads its tables of `rows` rows.
pub fn build(db: &Database, rows: i64) {
    db.schema(&format!("CREATE SCHEMA AUTHORIZATION {USER}")).unwrap();
    scripted_load::load(&db.session(USER), rows);
}

/// Measures `script` on `threads` terminals of `connect`, on tables of
/// `rows` rows, for `secs` each run, the case named with the store's
/// settings `store`.
pub fn measure<K: Connect>(bench: &Bench, connect: &K, (script, threads, rows, store): (&Script, usize, i64, &str), secs: Duration) {
    let totals = RefCell::new(Totals::default());
    let failed = RefCell::new(BTreeMap::<Failed, u64>::new());
    // A phase of writes first, untimed, for so many seconds as
    // TURBOREL_OLTP_PREWRITE_SECS says, so the reads after it meet the
    // leaves its writes split.
    if let Some(prewrite) = std::env::var("TURBOREL_OLTP_PREWRITE_SECS").ok().and_then(|s| s.parse::<f64>().ok()) {
        let writes = SCRIPTS.iter().find(|s| s.name == "write_only").unwrap();
        let before = hints(&mut connect.connect(USER));
        on_threads(threads, Duration::from_secs_f64(prewrite), |t, until| {
            Terminal::new(connect.connect(USER), writes, rows, 900_000 + t as u64).run(until)
        });
        hint_shares("hints, writes before:", before, hints(&mut connect.connect(USER)));
    }
    let hinted = hints(&mut connect.connect(USER));
    let before = statements(&mut connect.connect(USER), TABLES);
    let label = format!("sb {} {rows} rows {store} {}s", script.name, secs.as_secs_f64());
    bench.measure(Case::new(label, "transactions").threads(threads), || {
        let run = totals.borrow().runs as u64;
        let (tallies, wall) =
            on_threads(threads, secs, |t, until| Terminal::new(connect.connect(USER), script, rows, run * 1_000 + t as u64 + 1).run(until));
        let events = tallies.iter().map(|t| t.events).sum();
        if totals.borrow_mut().count(wall, events) {
            for (code, n) in tallies.iter().flat_map(|t| t.failed.iter()) {
                *failed.borrow_mut().entry(*code).or_default() += n;
            }
        }
        events
    });
    totals.borrow().report(threads);
    let failed = failed.into_inner();
    if !failed.is_empty() {
        let each: Vec<String> = failed.iter().map(|(code, n)| format!("SQLCODE {} x{n}", code.0)).collect();
        note(&format!("failed: {}", each.join(", ")));
    }
    hint_shares("hints, every run:", hinted, hints(&mut connect.connect(USER)));
    let after = statements(&mut connect.connect(USER), TABLES);
    statement_rows("rows a statement, every run counted:", &before, &after);
}

/// The statements whose statistics are reported, those on the tables.
const TABLES: &str = "%SBTEST%";
