//! \[DESIGN\] Where a connection's requests run (RULES.md D767). Each takes
//! a worker's permit first. It runs on the connection's home
//! (`native/home.rs`) while it has one, and otherwise on any free thread of
//! the blocking pool. A session's end runs on any free thread too
//! (`native.rs`).

use turborel::db::Database;

use super::home::{Home, Job, KEPT};
use super::lent::{Loan, Running};
use super::requests::Work;
use crate::server::{Permit, Services};

/// A request of a connection's, its permit taken, as `Loan::run` does it.
pub(super) struct Served {
    pub(super) loan: Loan,
    pub(super) work: Work,
    pub(super) running: Running,
    pub(super) permit: Permit,
    /// SERVER.BATCH_BYTES, SERVER.MAX_STATEMENTS and SERVER.LOB_INLINE_BYTES.
    pub(super) limits: (usize, usize, usize),
}

impl Job for Served {
    fn run(self) {
        self.run_on(true);
    }
}

impl Served {
    /// Runs it, on its connection's home if `homed`.
    fn run_on(self, homed: bool) {
        let Served { loan, work, mut running, permit, limits } = self;
        running.at_home(homed);
        loan.run(work, &running, permit, limits);
    }

    /// Runs it on any free thread of the blocking pool. It is not waited
    /// for, as the loan comes back once it is done. A runtime stopping drops
    /// it unrun, which gives the loan back failed. \[EXTENSION\] The thread
    /// is clocked as `db`'s while it runs, as it serves that database alone
    /// meanwhile (RULES.md D3570).
    fn apart(self, db: Database) {
        drop(tokio::task::spawn_blocking(move || {
            let _clocked = db.cpu_clocked();
            self.run_on(false);
        }));
    }
}

/// Runs `served` on the connection's `home`. A connection with no home, or
/// whose home retired, gets a new one if a place is free (`Services::hot`).
/// Otherwise `served` runs apart.
pub(super) fn homed(home: &mut Option<Home<Served>>, services: &Services, served: Served) {
    let Some(served) = sent(home.as_ref(), served) else { return };
    *home = services.hot().map(|place| Home::open(place, KEPT, Some(services.served().db.clone())));
    if let Some(served) = sent(home.as_ref(), served) {
        served.apart(services.served().db.clone());
    }
}

/// `served` back unless `home` took it.
fn sent(home: Option<&Home<Served>>, served: Served) -> Option<Served> {
    match home {
        Some(home) => home.send(served).err(),
        None => Some(served),
    }
}
