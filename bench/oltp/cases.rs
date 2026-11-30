//! Every case a run measures, in order. The order-entry workload runs with
//! each procedure set named, then each scripted workload named. Each runs
//! at each thread count, each on a database of its own, loaded anew, as
//! the measurement box restores its data for each run, and removed after.

use std::path::Path;
use std::time::Instant;

use turborel::db::Database;

use crate::client::{Connect, InProcess};
use crate::harness::{Bench, note};
use crate::settings::Settings;
use crate::{orders_run, scripted, scripted_run};

/// How the terminals reach a database, in this process or through a server.
pub trait Serve {
    /// What makes their clients, kept while the case runs.
    type Served: Connect;

    /// The terminals' way to `db`.
    fn serve(&self, db: Database) -> Self::Served;
}

/// Terminals in this process, each a session.
pub struct Embedded;

impl Serve for Embedded {
    type Served = InProcess;

    fn serve(&self, db: Database) -> InProcess {
        InProcess(db)
    }
}

/// A new database in `dir`, built by `build`, its load timed.
fn built(settings: &Settings, dir: &Path, build: impl FnOnce(&Database)) -> Database {
    let db = settings.store.open(dir);
    let loading = Instant::now();
    build(&db);
    note(&format!("loaded in {:.1} s", loading.elapsed().as_secs_f64()));
    db
}

/// Measures every case `settings` names, its terminals reaching each
/// database as `serve` says.
pub fn run(bench: &Bench, settings: &Settings, serve: &impl Serve) {
    if settings.runs("orders") {
        for set in &settings.procedures {
            for &threads in &settings.threads {
                let dir = bench.path(&format!("orders-{set}-{threads}"));
                let db = built(settings, &dir, |db| orders_run::build(db, set));
                orders_run::measure(bench, &serve.serve(db), (set, threads, &settings.store.label()), settings.secs);
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }
    for script in scripted::SCRIPTS.iter().filter(|s| settings.runs(s.name)) {
        for &threads in &settings.threads {
            let dir = bench.path(&format!("{}-{threads}", script.name));
            let db = built(settings, &dir, |db| scripted_run::build(db, settings.table_size));
            let case = (script, threads, settings.table_size, &*settings.store.label());
            scripted_run::measure(bench, &serve.serve(db), case, settings.secs);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
