//! A replica's state transfer installed while its consensus moves on, and
//! its database opened again in place (RULES.md D3620 to D3623). No fetch
//! begins while an install runs. An export not whole, or of a database
//! holding nothing over a journal that let records go, is fetched again,
//! and nothing of the database goes meanwhile. An export whose records end
//! before the journal begins is never served. A database opened again in
//! place that finds no catalog is refused, unless its directory is marked
//! made again. Each fetcher is a driver whose consensus gives what the test
//! asks of it, over a transport that keeps what it sends.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use turborel::db::{Database, OpenOptions, Standby, StateSource};
use turborel::disk::io::{FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result};
use turborel::files::REMADE;
use turborel::log::{Log, Lsn};
use turborel::threads::JobPolicy;
use turborel_replication::driver::{Inbox, Unwatched};
use turborel_replication::{
    ANSWER, Consensus, Driver, GroupLogs, Input, Output, Parts, REQUEST, ReplicaId, StateTransfer, Transport, WholeFiles,
};
use turborel_test_support::database::rows;

use crate::driver::{Stepping, parts};
use crate::transfer::filled;

/// The replica fetched from.
const SERVING: ReplicaId = ReplicaId(2);
/// The replica a later fetch is asked of.
const OTHER: ReplicaId = ReplicaId(3);
/// The tag of a request for the manifest, after a request's tag and its
/// fetch's number.
const MANIFEST_AT: usize = 9;
/// More ticks than a fetch refused waits before it begins again.
const WAITED: u32 = 100;

/// The frames sent, each to its replica.
type Sent = Arc<Mutex<Vec<(ReplicaId, Vec<u8>)>>>;

/// A transport of a group of three that keeps what it sends.
struct Keeping(Sent);

impl Transport for Keeping {
    fn send(&self, to: ReplicaId, frame: &[u8]) -> Result<()> {
        self.0.lock().unwrap().push((to, frame.to_vec()));
        Ok(())
    }
    fn members(&self) -> Vec<ReplicaId> {
        vec![ReplicaId(1), SERVING, OTHER]
    }
}

/// The outputs a consensus gives at its next tick, and the installs it
/// was told of.
#[derive(Clone, Default)]
struct Asked {
    outputs: Arc<Mutex<Vec<Output>>>,
    installed: Arc<Mutex<Vec<Lsn>>>,
}

/// A consensus that gives, at a tick, every output asked of it since.
struct Asking(Asked);

impl Consensus for Asking {
    fn name(&self) -> &'static str {
        "asking"
    }
    fn step(&mut self, input: Input, out: &mut Vec<Output>) {
        if input == Input::Tick {
            out.append(&mut self.0.outputs.lock().unwrap());
        } else if let Input::Installed { holds, .. } = input {
            self.0.installed.lock().unwrap().push(holds);
        }
    }
}

/// A replica fetching state: its driver, its database following in `fs`
/// at `/db`, and what it stages in `staging`.
struct Fetcher {
    driver: Arc<Driver>,
    db: Database,
    fs: Arc<dyn FileSystem>,
    staging: Arc<dyn FileSystem>,
    asked: Asked,
    sent: Sent,
    inbox: Arc<Inbox>,
}

impl Fetcher {
    /// A replica whose journal begins after `first`, its database made new.
    fn new(first: Lsn) -> Fetcher {
        let (asked, sent, inbox) = (Asked::default(), Sent::default(), Arc::<Inbox>::default());
        let staging: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let driver = Driver::new(Parts {
            first,
            transport: Arc::new(Keeping(Arc::clone(&sent))),
            inbox: Arc::clone(&inbox),
            transfer: Arc::new(WholeFiles::new(Arc::clone(&staging), PathBuf::from("/transfer"))),
            ..parts(Box::new(Asking(asked.clone())), Arc::new(Stepping), Arc::new(Unwatched))
        });
        let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let db = Database::new();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(&driver)))).unwrap();
        let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
        driver.join(holds).unwrap();
        Fetcher { driver, db, fs, staging, asked, sent, inbox }
    }

    /// Asks its consensus to give `output` at the next tick.
    fn ask(&self, output: Output) {
        self.asked.outputs.lock().unwrap().push(output);
    }

    /// The frames sent to `to` since this was last asked of `to`, taken.
    fn taken(&self, to: ReplicaId) -> Vec<Vec<u8>> {
        let mut sent = self.sent.lock().unwrap();
        let (to_it, rest): (Vec<_>, Vec<_>) = sent.drain(..).partition(|(at, _)| *at == to);
        *sent = rest;
        to_it.into_iter().map(|(_, frame)| frame).collect()
    }

    /// Whether its catalog is in its directory.
    fn has_catalog(&self) -> bool {
        (0..2).any(|n| self.fs.exists(&Path::new("/db").join(format!("catalog.{n}"))).unwrap())
    }

    /// Fetches from `SERVING`, which answers each request out of `export`,
    /// until the fetch is done and its install is owed.
    fn fetch(&self, export: &mut dyn StateSource) {
        self.ask(Output::FetchState { from: SERVING });
        let serving = WholeFiles::new(Arc::new(MemoryFileSystem::new()), PathBuf::from("/serving"));
        for _ in 0..10_000 {
            self.driver.move_on().unwrap();
            if self.driver.owes() {
                return;
            }
            for request in self.taken(SERVING) {
                if let Some(answer) = serving.serve(export, (ReplicaId(1), 7), &request).unwrap() {
                    self.inbox.push(SERVING, answer);
                }
            }
        }
        panic!("the fetch did not end");
    }

    /// Whether, within `WAITED` ticks, it asks `SERVING` for a manifest
    /// again, a fetch begun anew.
    fn fetches_again(&self) -> bool {
        (0..WAITED).any(|_| {
            self.driver.move_on().unwrap();
            self.taken(SERVING).iter().any(|frame| frame[0] == REQUEST && frame[MANIFEST_AT] == 1)
        })
    }
}

/// The standby of a database whose install first runs `during`.
struct Hooked<'a> {
    db: &'a Database,
    during: Box<dyn Fn() + Send + Sync + 'a>,
}

impl Standby for Hooked<'_> {
    fn replay(&self, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<Lsn> {
        Standby::replay(self.db, records)
    }
    fn promote(&self, log: Arc<dyn Log>) -> Result<()> {
        Standby::promote(self.db, log)
    }
    fn depose(&self) -> Result<()> {
        Standby::depose(self.db)
    }
    fn reopen(&self) -> Result<Lsn> {
        Standby::reopen(self.db)
    }
    fn export(&self) -> Result<Box<dyn StateSource>> {
        Standby::export(self.db)
    }
    fn import(&self, source: Box<dyn StateSource>) -> Result<Lsn> {
        (self.during)();
        Standby::import(self.db, source)
    }
    fn retire(&self) -> Result<()> {
        Standby::retire(self.db)
    }
}

/// Verifies: [EXTENSION] RULES.md D3621, D57. A replica installs a state
/// transfer, and as the install runs, the core's lock let go, its
/// consensus asks a fetch from another replica, as a view change does. No
/// fetch begins meanwhile, so the install's staging stays, and the
/// database installs the export whole, holding every row and its catalog.
/// The fetch asked begins once the install ends. Regression test (R-TEST-7):
/// the fetch began at once and cleared the staging, and the install, its
/// state files removed, failed reading a staged file (SQLCODE -915),
/// leaving no catalog.
#[test]
fn a_fetch_asked_while_an_install_runs_begins_once_it_ends() {
    let f = Fetcher::new(Lsn(0));
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 3000_i32);
    let mut export = source.export().unwrap();
    f.fetch(&mut *export);
    let hooked = Hooked {
        db: &f.db,
        during: Box::new(|| {
            f.ask(Output::FetchState { from: OTHER });
            f.driver.step_inputs().unwrap();
            assert!(f.taken(OTHER).is_empty(), "no fetch begins while the install runs");
        }),
    };
    f.driver.carry_out(&hooked).unwrap();
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["3000".to_owned()]));
    assert!(f.has_catalog());
    assert_eq!(f.asked.installed.lock().unwrap().len(), 1_usize);
    assert!(f.taken(OTHER).iter().any(|frame| frame[0] == REQUEST), "the fetch asked begins once the install ends");
}

/// Verifies: [EXTENSION] RULES.md D3622. A state transfer fetched whose
/// staged file is gone before it is installed, as another fetch's clearing
/// would leave it, is not installed. The consensus is told nothing, the
/// database keeps its catalog, and after a while the replica fetches the
/// state again from the manifest. Regression test (R-TEST-7): the install
/// removed the database's state files first, then failed reading the
/// staged file, leaving no catalog and the replica stuck.
#[test]
fn an_export_not_whole_is_fetched_again_and_nothing_of_the_database_goes() {
    let f = Fetcher::new(Lsn(0));
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 3000_i32);
    let mut export = source.export().unwrap();
    f.fetch(&mut *export);
    f.staging.remove(Path::new("/transfer/0")).unwrap();
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none());
    assert!(f.asked.installed.lock().unwrap().is_empty(), "the consensus is told of no install");
    assert!(f.has_catalog(), "nothing of the database went");
    assert!(!f.fs.exists(&Path::new("/db").join(REMADE)).unwrap());
    assert!(f.fetches_again(), "the state is fetched again");
}

/// Verifies: [EXTENSION] RULES.md D3623. An export of a database made new,
/// holding nothing, is refused over a replica whose journal let records
/// go, so the replica keeps its database and fetches again. The same
/// export installs over a replica whose journal let none go, as its
/// journal holds every record after it. Regression test (R-TEST-7): a
/// replica installed a peer's empty state at position 0 and lost the rows
/// and users its own database held.
#[test]
fn an_empty_state_is_never_installed_over_a_journal_that_let_records_go() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let empty = Database::new();
    empty.open_files(&fs, Path::new("/empty"), &OpenOptions::default()).unwrap();
    let behind = Fetcher::new(Lsn(5));
    behind.fetch(&mut *empty.export().unwrap());
    behind.driver.carry_out(&behind.db).unwrap();
    assert!(behind.driver.failed().is_none());
    assert!(behind.asked.installed.lock().unwrap().is_empty(), "refused over records let go");
    assert!(behind.fetches_again(), "the state is fetched again");

    let whole = Fetcher::new(Lsn(0));
    whole.fetch(&mut *empty.export().unwrap());
    whole.driver.carry_out(&whole.db).unwrap();
    assert_eq!(*whole.asked.installed.lock().unwrap(), vec![Lsn(0)], "installed over a journal that let none go");
}

/// Verifies: [EXTENSION] RULES.md D3622. A replica whose database holds
/// less than its journal's window, as one made anew from nothing does,
/// and that fetches the state, is given no records meanwhile and does not
/// fail. Regression test (R-TEST-7): the delivery failed (SQLCODE -910),
/// the database holding the log before the window begins, again at every
/// start.
#[test]
fn a_delivery_waits_for_the_state_being_fetched() {
    let f = Fetcher::new(Lsn(5));
    f.ask(Output::FetchState { from: SERVING });
    f.ask(Output::Deliver { through: Lsn(6) });
    f.driver.move_on().unwrap();
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none());
}

/// Verifies: [EXTENSION] RULES.md D3623. A replica whose database holds
/// nothing while its journal begins after a position it let go answers no
/// request for its state, as a replica installing it could take nothing
/// after it. One whose journal let nothing go answers. Regression test
/// (R-TEST-7): a member's database made anew over its log handed out its
/// empty state, which others installed at position 0.
#[test]
fn a_state_behind_the_journal_is_never_served() {
    let staging: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let request = WholeFiles::new(staging, PathBuf::from("/asking")).begin(ReplicaId(1)).unwrap().request().unwrap();
    for (first, answered) in [(Lsn(5), false), (Lsn(0), true)] {
        let f = Fetcher::new(first);
        f.inbox.push(SERVING, request.clone());
        f.driver.move_on().unwrap();
        f.driver.carry_out(&f.db).unwrap();
        let answers = f.taken(SERVING);
        assert_eq!(answers.iter().any(|frame| frame[0] == ANSWER), answered, "journal after {first:?}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3620, D57. A database opened again in
/// place whose catalog is gone is refused (SQLCODE -910), never made anew
/// over the log its replica keeps. Its directory marked made again, as an
/// install that failed part way leaves it, it is made anew, holding no
/// record, and the mark is taken out. Regression test (R-TEST-7): it was
/// made anew in place, its log present, with no mark.
#[test]
fn a_database_opened_again_in_place_without_its_catalog_is_refused() {
    let f = Fetcher::new(Lsn(0));
    for n in 0..2 {
        let path = Path::new("/db").join(format!("catalog.{n}"));
        if f.fs.exists(&path).unwrap() {
            f.fs.remove(&path).unwrap();
        }
    }
    Standby::depose(&f.db).unwrap();
    let refused = Standby::reopen(&f.db).unwrap_err();
    assert_eq!(refused.code, Code::Api);
    assert!(refused.msg.contains("not made anew"), "{}", refused.msg);
    assert!(!f.has_catalog());
    f.fs.open(&Path::new("/db").join(REMADE), OpenMode::CreateNew).unwrap();
    Standby::depose(&f.db).unwrap();
    assert_eq!(Standby::reopen(&f.db).unwrap(), Lsn(0));
    assert!(f.has_catalog());
    assert!(!f.fs.exists(&Path::new("/db").join(REMADE)).unwrap(), "the mark is taken out");
}
