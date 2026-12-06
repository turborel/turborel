//! A replica's state transfer installed while its consensus moves on, and
//! its database opened again in place (RULES.md D3620 to D3624). No fetch
//! begins while an install runs. An export not whole is fetched again, and
//! nothing of the database goes meanwhile. An export whose records end
//! before the journal begins is never served. One whose records begin
//! before the journal is installed from where the journal begins, and one
//! whose records end before it is refused, then served again from a
//! checkpoint the member serving takes as asked. Each refusal is told,
//! with its reason. A database opened again in place that finds no
//! catalog is refused, unless its directory is marked made again. A
//! database whose log was lost keeps its files and awaits the state.
//! Each fetcher is a driver whose consensus gives what the test asks of
//! it, over a transport that keeps what it sends.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use turborel::db::{
    Database, ExportedFile, LogStorage, OpenOptions, OpenedLog, RECORDS_FILE, Standby, StateSource, StorePlace, decode_records,
};
use turborel::disk::io::{FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel::files::REMADE;
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;
use turborel_replication::driver::{Inbox, StateRefusal, Watch};
use turborel_replication::{
    ANSWER, Consensus, Driver, GroupLogs, Input, Output, Parts, REQUEST, Record, ReplicaEvent, ReplicaId, Role, StateTransfer, Transport,
    WholeFiles,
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
        let mut sent = self.0.lock().map_err(|_| SqlError::new(Code::Api, "[TOOL] the frames sent are poisoned"))?;
        sent.push((to, frame.to_vec()));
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

/// The refusals of state transfers a driver told, each with its member.
type Refused = Arc<Mutex<Vec<(ReplicaId, StateRefusal)>>>;

/// The promotions a driver told, each with its view: waiting, with where
/// the database holds the log and where the log ends, or done.
type Served = Arc<Mutex<Vec<(u64, Option<(Lsn, Lsn)>)>>>;

/// A watch that keeps the refusals and promotions told, and tells nothing
/// else.
struct Refusals(Refused, Served);

impl Watch for Refusals {
    fn committed(&self, _window: (Lsn, Lsn), _log: &[Record]) {}
    fn serving(&self, view: u64) {
        self.1.lock().unwrap().push((view, None));
    }
    fn serve_waits(&self, view: u64, holds: Lsn, op: Lsn) {
        self.1.lock().unwrap().push((view, Some((holds, op))));
    }
    fn stopped(&self) {}
    fn outcome(&self, _at: Lsn, _record: &[u8], _kept: Option<bool>) {}
    fn event(&self, _event: &ReplicaEvent) {}
    fn refused(&self, member: ReplicaId, refusal: &StateRefusal) {
        self.0.lock().unwrap().push((member, refusal.clone()));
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
    refused: Refused,
    served: Served,
}

impl Fetcher {
    /// A replica whose journal begins after `first`, its database made new.
    fn new(first: Lsn) -> Fetcher {
        Fetcher::over(first, Arc::new(MemoryFileSystem::new()))
    }

    /// A replica whose journal begins after `first`, its database opened
    /// to follow from what `fs` holds at `/db`.
    fn over(first: Lsn, fs: Arc<dyn FileSystem>) -> Fetcher {
        let (asked, sent, inbox) = (Asked::default(), Sent::default(), Arc::<Inbox>::default());
        let (refused, served) = (Refused::default(), Served::default());
        let staging: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let driver = Driver::new(Parts {
            first,
            transport: Arc::new(Keeping(Arc::clone(&sent))),
            inbox: Arc::clone(&inbox),
            transfer: Arc::new(WholeFiles::new(Arc::clone(&staging), PathBuf::from("/transfer"))),
            ..parts(Box::new(Asking(asked.clone())), Arc::new(Stepping), Arc::new(Refusals(Arc::clone(&refused), Arc::clone(&served))))
        });
        let db = Database::new();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(&driver)))).unwrap();
        let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
        driver.join(holds).unwrap();
        Fetcher { driver, db, fs, staging, asked, sent, inbox, refused, served }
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
        (0_u8..2).any(|n| self.fs.exists(&Path::new("/db").join(format!("catalog.{n}"))).unwrap())
    }

    /// Fetches from `SERVING`, which answers each request out of `export`,
    /// until the fetch is done and its install is owed.
    fn fetch(&self, export: &mut dyn StateSource) {
        self.ask(Output::FetchState { from: SERVING });
        let serving = WholeFiles::new(Arc::new(MemoryFileSystem::new()), PathBuf::from("/serving"));
        for _ in 0_u32..10_000 {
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

/// Verifies: [EXTENSION] RULES.md D3622, D3624. A state transfer fetched
/// whose staged file is gone before it is installed, as another fetch's
/// clearing would leave it, is not installed. The consensus is told
/// nothing, the database keeps its catalog, the refusal is told as not
/// whole, and after a while the replica fetches the state again from the
/// manifest. Regression test (R-TEST-7): the install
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
    let refused = f.refused.lock().unwrap().clone();
    let [(member, StateRefusal::NotWhole { why })] = &refused[..] else { panic!("{refused:?}") };
    assert_eq!(*member, SERVING);
    assert!(!why.is_empty(), "the refusal tells its error");
    assert!(f.fetches_again(), "the state is fetched again");
}

/// Verifies: [EXTENSION] RULES.md D3623, D3802. An export of a group's
/// database holding nothing, served by a replica whose journal let
/// nothing go, is installed at once by a replica whose journal let
/// nothing go either. One whose journal let records go is refused it,
/// told as before, as its database would lack the records between, and
/// it fetches again, as its log is never let go to take a state behind it.
#[test]
fn an_empty_state_is_installed_unless_it_ends_before_the_journal() {
    // A replica's database made new, whose journal let nothing go.
    let empty = Fetcher::new(Lsn(0)).db;
    let current = Fetcher::new(Lsn(0));
    current.fetch(&mut *empty.export().unwrap());
    current.driver.carry_out(&current.db).unwrap();
    assert!(current.driver.failed().is_none());
    assert_eq!(*current.asked.installed.lock().unwrap(), vec![Lsn(0)], "installed at once");
    assert!(current.refused.lock().unwrap().is_empty());
    let behind = Fetcher::new(Lsn(5));
    behind.fetch(&mut *empty.export().unwrap());
    behind.driver.carry_out(&behind.db).unwrap();
    assert!(behind.driver.failed().is_none());
    assert!(behind.asked.installed.lock().unwrap().is_empty());
    assert_eq!(*behind.refused.lock().unwrap(), [(SERVING, StateRefusal::Before { through: Lsn(0), first: Lsn(5) })]);
    assert!(behind.fetches_again());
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

/// Verifies: [EXTENSION] RULES.md D3623, D3624. A replica whose database
/// holds nothing while its journal begins after a position it let go
/// answers no request for its state, as a replica installing it could
/// take nothing after it, so no replica installs it at position 0. The
/// refusal is told as behind, once though the request is asked again. One
/// whose journal let nothing go answers and tells nothing. Regression test
/// (R-TEST-7): a member's database made anew over its log handed out its
/// empty state, which others installed at position 0.
#[test]
fn a_state_behind_the_journal_is_never_served() {
    let staging: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let request = WholeFiles::new(staging, PathBuf::from("/asking")).begin(ReplicaId(1)).unwrap().request().unwrap();
    for (first, answered) in [(Lsn(5), false), (Lsn(0), true)] {
        let f = Fetcher::new(first);
        for _ in 0_u8..2 {
            f.inbox.push(SERVING, request.clone());
            f.driver.move_on().unwrap();
            f.driver.carry_out(&f.db).unwrap();
        }
        let answers = f.taken(SERVING);
        assert_eq!(answers.iter().any(|frame| frame[0] == ANSWER), answered, "journal after {first:?}");
        let told = if answered { Vec::new() } else { vec![(SERVING, StateRefusal::Behind { through: Lsn(0), first })] };
        assert_eq!(*f.refused.lock().unwrap(), told, "journal after {first:?}");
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
    for n in 0_u8..2 {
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

/// An export fetched by `fetching` from `export`, served by whole files.
fn staged(fetching: &WholeFiles, export: &mut dyn StateSource) -> Box<dyn StateSource> {
    let serving = WholeFiles::new(Arc::new(MemoryFileSystem::new()), PathBuf::from("/serving"));
    let mut fetch = fetching.begin(SERVING).unwrap();
    loop {
        let Some(request) = fetch.request() else {
            fetch.waited();
            continue;
        };
        let answer = serving.serve(export, (ReplicaId(1), 7), &request).unwrap().unwrap();
        if fetch.take(&answer).unwrap() {
            return fetch.fetched().unwrap();
        }
    }
}

/// A following database of `fs` at `dir`, and whether its catalog is there.
fn follower(fs: &Arc<dyn FileSystem>, dir: &str) -> (Database, impl Fn() -> bool) {
    let db = Database::new();
    db.open_following(fs, Path::new(dir), &OpenOptions::default()).unwrap();
    let (fs, dir) = (Arc::clone(fs), PathBuf::from(dir));
    (db, move || (0_u8..2).any(|n| fs.exists(&dir.join(format!("catalog.{n}"))).unwrap()))
}

/// Verifies: [EXTENSION] RULES.md D3622. A following database given an
/// export one of whose staged files is gone refuses it before anything of
/// its own goes, so its catalog stays and its directory is not marked.
/// Regression test (R-TEST-7): its state files went first, and the install
/// then failed reading the staged file, leaving no catalog.
#[test]
fn an_install_finds_its_export_whole_before_its_own_files_go() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 3000_i32);
    let fetched = staged(&WholeFiles::new(Arc::clone(&fs), PathBuf::from("/staged")), &mut *source.export().unwrap());
    let (db, has_catalog) = follower(&fs, "/follower");
    fs.remove(Path::new("/staged/0")).unwrap();
    assert!(Standby::import(&db, fetched).is_err());
    assert!(has_catalog(), "nothing of its own went");
    assert!(!fs.exists(&Path::new("/follower").join(REMADE)).unwrap());
}

/// An export whose files read whole a byte at a time and end at once
/// read in pieces, so it is found whole and its copy then fails.
struct Torn(Box<dyn StateSource>);

impl StateSource for Torn {
    fn image(&self) -> &[u8] {
        self.0.image()
    }
    fn files(&self) -> &[ExportedFile] {
        self.0.files()
    }
    fn read(&mut self, file: usize, at: u64, into: &mut [u8]) -> Result<usize> {
        if into.len() > 1 { Ok(0) } else { self.0.read(file, at, into) }
    }
}

/// Verifies: [EXTENSION] RULES.md D3620, D3622. An install that fails
/// once it began replacing a following database's files leaves its
/// directory marked made again and no catalog. The database opened again
/// in place is then made anew there, holding no record, over the log it
/// kept, so its replica fetches the state again, and the mark is taken
/// out. Regression test (R-TEST-7): the opening again was refused for
/// good (SQLCODE -910), the directory holding a log and no catalog.
#[test]
fn an_install_that_fails_once_begun_leaves_a_directory_made_anew() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 3000_i32);
    let (db, has_catalog) = follower(&fs, "/follower");
    assert!(Standby::import(&db, Box::new(Torn(source.export().unwrap()))).is_err());
    let mark = Path::new("/follower").join(REMADE);
    assert!(!has_catalog() && fs.exists(&mark).unwrap(), "no catalog, and the mark");
    Standby::depose(&db).unwrap();
    assert_eq!(Standby::reopen(&db).unwrap(), Lsn(0));
    assert!(has_catalog() && !fs.exists(&mark).unwrap(), "made anew, the mark taken out");
}

/// A log storage giving one log in memory, whose positions follow each
/// other as a group's do.
struct Given(Arc<MemoryLog>);

impl LogStorage for Given {
    fn name(&self) -> &'static str {
        "given"
    }
    fn open(&self, _place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        let log: Arc<dyn Log> = Arc::<MemoryLog>::clone(&self.0);
        Ok(Some(OpenedLog { log, cut: 0_u64 }))
    }
    fn exists(&self, _place: &StorePlace<'_>) -> Result<bool> {
        Ok(false)
    }
    fn create(&self, _place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        let log: Arc<dyn Log> = Arc::<MemoryLog>::clone(&self.0);
        Ok(log)
    }
}

/// A database of `fs` at `dir`, its log's positions following each other
/// as a group's do, whose checkpoint was taken while a transaction was
/// open, so its export carries the records from that transaction's first.
/// It holds 150 rows committed by then.
fn open_at_checkpoint(fs: &Arc<dyn FileSystem>, dir: &str) -> Database {
    let db = Database::new();
    db.set_log_storage(Box::new(Given(Arc::new(MemoryLog::new())))).unwrap();
    db.open_files(fs, Path::new(dir), &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, S CHAR(200))").unwrap();
    let filling = db.session("APP");
    for k in 0_i32..100_i32 {
        filling.run(&format!("INSERT INTO T VALUES ({k}, 'row {k}')")).unwrap();
    }
    filling.commit().unwrap();
    drop(filling);
    let open = db.session("APP");
    for k in 1000_i32..1050_i32 {
        open.run(&format!("INSERT INTO T VALUES ({k}, 'open {k}')")).unwrap();
    }
    let other = db.session("APP");
    for k in 2000_i32..2050_i32 {
        other.run(&format!("INSERT INTO T VALUES ({k}, 'other {k}')")).unwrap();
        other.commit().unwrap();
    }
    drop(other);
    db.checkpoint().unwrap();
    open.commit().unwrap();
    db
}

/// The position before the first record `export` carries, and where its
/// records end.
fn carried(export: &mut dyn StateSource) -> (Lsn, Lsn) {
    let index = export.files().iter().position(|f| f.within == Path::new(RECORDS_FILE)).unwrap();
    let length = usize::try_from(export.files()[index].length).unwrap();
    let mut bytes = vec![0_u8; length];
    let mut at = 0_usize;
    while at < length {
        at += export.read(index, u64::try_from(at).unwrap(), &mut bytes[at..]).unwrap();
    }
    let (holds, records) = decode_records(&bytes).unwrap();
    (holds, Lsn(holds.0 + u64::try_from(records.len()).unwrap()))
}

/// Verifies: [DESIGN] RULES.md D3802, D57. A replica whose journal begins
/// after a position its database lacks, as an elected primary's whose
/// database is behind does, installs a state whose records begin before
/// the journal. Its database takes the records the journal let go, so the
/// consensus is told it holds the log through where the journal begins,
/// and takes up the rest of the records after it. Its database holds every
/// row committed. A state whose records end before the journal begins is
/// refused, told as before, and fetched again. Regression test (R-TEST-7):
/// the consensus was told the export's position, before its window, and
/// let its whole log go, acknowledged records with it.
#[test]
fn a_state_whose_records_begin_before_the_journal_is_installed_from_where_it_begins() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = open_at_checkpoint(&fs, "/source");
    let (holds, through) = carried(&mut *source.export().unwrap());
    assert!(through.0 > holds.0 + 2, "the export carries records: {holds:?} to {through:?}");
    let first = Lsn(holds.0.midpoint(through.0));
    let f = Fetcher::new(first);
    f.fetch(&mut *source.export().unwrap());
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none(), "{:?}", f.driver.failed());
    assert_eq!(*f.asked.installed.lock().unwrap(), [first]);
    assert_eq!(f.driver.holds(), first);
    assert!(f.refused.lock().unwrap().is_empty());
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["150".to_owned()]));
    let after = Lsn(through.0 + 1);
    let g = Fetcher::new(after);
    g.fetch(&mut *source.export().unwrap());
    g.driver.carry_out(&g.db).unwrap();
    assert!(g.asked.installed.lock().unwrap().is_empty());
    assert_eq!(*g.refused.lock().unwrap(), [(SERVING, StateRefusal::Before { through, first: after })]);
    assert!(g.fetches_again());
}

/// Verifies: [DESIGN] RULES.md D3804, D57. A replica made primary of its
/// view while its database holds less than the log it took over, as one
/// elected with its database behind is, waits to serve, told so, and its
/// driver goes on. Not yet promoted, it installs the state it fetches,
/// and once its database holds the whole log it is promoted, told as
/// serving. Regression test (R-TEST-7): the promotion failed the driver,
/// and nothing asked it again, so the group never served.
#[test]
fn a_primary_whose_database_holds_less_serves_once_it_takes_the_state() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 300_i32);
    let (holds, _) = carried(&mut *source.export().unwrap());
    assert!(holds > Lsn(0));
    let f = Fetcher::new(Lsn(0));
    f.ask(Output::Retain { through: holds });
    f.ask(Output::Role(Role::Primary { view: 1 }));
    f.driver.move_on().unwrap();
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none(), "{:?}", f.driver.failed());
    assert_eq!(*f.served.lock().unwrap(), [(1, Some((Lsn(0), holds)))]);
    assert_eq!(f.driver.serving(), None);
    f.fetch(&mut *source.export().unwrap());
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none(), "{:?}", f.driver.failed());
    assert_eq!(f.served.lock().unwrap().last(), Some(&(1, None)));
    assert_eq!(f.driver.serving(), Some(1));
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["300".to_owned()]));
}

/// A database of `fs` at `dir`, its log's positions following each other
/// as a group's do and its checkpoints taken only as asked, given 100
/// rows before its checkpoint and 50 after, as a group that then writes
/// nothing more leaves it.
fn quiet_since_checkpoint(fs: &Arc<dyn FileSystem>, dir: &str) -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log_storage(Box::new(Given(Arc::new(MemoryLog::new())))).unwrap();
    db.open_files(fs, Path::new(dir), &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, S CHAR(200))").unwrap();
    let filling = db.session("APP");
    for k in 0_i32..100_i32 {
        filling.run(&format!("INSERT INTO T VALUES ({k}, 'row {k}')")).unwrap();
    }
    filling.commit().unwrap();
    db.checkpoint().unwrap();
    for k in 100_i32..150_i32 {
        filling.run(&format!("INSERT INTO T VALUES ({k}, 'row {k}')")).unwrap();
        filling.commit().unwrap();
    }
    drop(filling);
    db
}

/// Verifies: [DESIGN] RULES.md D3805, D3802. A replica whose journal
/// begins after where the state of a quiet group's member ends, as one
/// that took a checkpoint the member serving did not, refuses that state
/// as before. Fetching again, it asks a fresh export of the same member,
/// which takes a checkpoint first, though none was due, and it installs
/// that state with every row. Regression test (R-TEST-7): the member
/// served the state of its old checkpoint again at every fetch, so the
/// replica refused it until a checkpoint came due, which in a group
/// writing nothing never did.
#[test]
fn a_state_refused_before_the_journal_is_served_again_from_a_checkpoint_taken() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = quiet_since_checkpoint(&fs, "/source");
    let (_, through) = carried(&mut *source.export().unwrap());
    let taken = source.checkpoints_taken();
    let first = Lsn(through.0 + 1);
    let fetcher = Fetcher::new(first);
    // Only a driver, which serves `source`.
    let serving = Fetcher::new(Lsn(0));
    fetcher.ask(Output::FetchState { from: SERVING });
    for _ in 0_u32..2_000_u32 {
        fetcher.driver.move_on().unwrap();
        for request in fetcher.taken(SERVING) {
            serving.inbox.push(ReplicaId(1), request);
        }
        serving.driver.move_on().unwrap();
        serving.driver.carry_out(&source).unwrap();
        for answer in serving.taken(ReplicaId(1)) {
            fetcher.inbox.push(SERVING, answer);
        }
        fetcher.driver.carry_out(&fetcher.db).unwrap();
        if !fetcher.asked.installed.lock().unwrap().is_empty() {
            break;
        }
    }
    assert!(fetcher.driver.failed().is_none(), "{:?}", fetcher.driver.failed());
    assert_eq!(*fetcher.refused.lock().unwrap(), [(SERVING, StateRefusal::Before { through, first })], "refused once");
    assert_eq!(fetcher.asked.installed.lock().unwrap().len(), 1_usize, "installed the second time");
    assert_eq!(source.checkpoints_taken(), taken + 1, "one checkpoint taken, as asked");
    assert_eq!(rows(&fetcher.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["150".to_owned()]));
}

/// The bytes of each catalog file `fs` holds at `/db`.
fn catalogs(fs: &Arc<dyn FileSystem>) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    for n in 0_u8..2 {
        let path = Path::new("/db").join(format!("catalog.{n}"));
        if fs.exists(&path).unwrap() {
            let file = fs.open(&path, OpenMode::ReadOnly).unwrap();
            let mut bytes = vec![0_u8; usize::try_from(file.size().unwrap()).unwrap()];
            let mut at = 0_usize;
            while at < bytes.len() {
                at += file.read_at(&mut bytes[at..], u64::try_from(at).unwrap()).unwrap();
            }
            found.push(bytes);
        }
    }
    found
}

/// A replica's database in `fs` at `/db` that installed `source`'s state,
/// of a checkpoint taken first, and was closed, and then its journal
/// lost, opened again over an empty one, as when `log/` was removed, with
/// the bytes of its catalog files as it was closed.
fn lost_log(fs: &Arc<dyn FileSystem>, source: &Database) -> (Fetcher, Vec<Vec<u8>>) {
    source.checkpoint().unwrap();
    let before = Fetcher::over(Lsn(0), Arc::clone(fs));
    before.fetch(&mut *source.export().unwrap());
    before.driver.carry_out(&before.db).unwrap();
    assert_eq!(rows(&before.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["150".to_owned()]));
    before.db.close().unwrap();
    drop(before);
    let kept = catalogs(fs);
    (Fetcher::over(Lsn(0), Arc::clone(fs)), kept)
}

/// Verifies: [DESIGN] RULES.md D3806, D57. A replica's database whose
/// journal was lost, as when `log/` was removed, keeps its files as they
/// were, its catalog unchanged and its directory not marked made again. It
/// holds the log through 0, awaits its group's state, and refuses a read
/// (SQLCODE -917) rather than answer it empty. It then installs the group's
/// state whole and holds every row. Regression test (R-TEST-7): its files
/// were removed as it opened and an empty database made in their place,
/// which answered reads empty, its table gone.
#[test]
fn a_database_whose_log_was_lost_keeps_its_files_and_takes_the_state() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = quiet_since_checkpoint(&fs, "/source");
    let node: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (f, kept) = lost_log(&node, &source);
    assert_eq!(f.driver.holds(), Lsn(0));
    assert!(Standby::awaits_state(&f.db));
    assert_eq!(catalogs(&node), kept, "its catalog is kept as it was");
    assert!(!node.exists(&Path::new("/db").join(REMADE)).unwrap());
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Err(Code::TransactionState), "a read is refused");
    f.fetch(&mut *source.export().unwrap());
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none(), "{:?}", f.driver.failed());
    assert!(!Standby::awaits_state(&f.db));
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["150".to_owned()]));
}

/// Verifies: [DESIGN] RULES.md D3806, D3804. A replica whose journal was
/// lost, made primary while no member gives it the state, as a group of
/// one whose `log/` was removed is, waits to serve, told so, its driver
/// going on, and its database is never promoted. Regression test
/// (R-TEST-7): its database, made anew empty, was promoted at once and
/// served an empty database.
#[test]
fn a_primary_whose_log_was_lost_never_serves_an_empty_database() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = quiet_since_checkpoint(&fs, "/source");
    let node: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (f, _) = lost_log(&node, &source);
    f.ask(Output::Role(Role::Primary { view: 1 }));
    f.driver.move_on().unwrap();
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none(), "{:?}", f.driver.failed());
    assert_eq!(*f.served.lock().unwrap(), [(1, Some((Lsn(0), Lsn(0))))], "it waits, told so");
    assert_eq!(f.driver.serving(), None);
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Err(Code::TransactionState));
}

/// Verifies: [DESIGN] RULES.md D3806, D3620. A replica's database whose
/// journal was lost, given its group's whole log from the first record
/// instead of a state, as a member recovering from a primary whose log
/// let nothing go is, is made anew in its directory then, its files given
/// up, and takes the log, holding its rows and serving reads.
#[test]
fn a_database_whose_log_was_lost_is_made_anew_for_the_whole_log() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = quiet_since_checkpoint(&fs, "/source");
    let node: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (f, kept) = lost_log(&node, &source);
    let group = Arc::new(MemoryLog::new());
    let writer = Database::new();
    let logged: Arc<dyn Log> = group.clone();
    writer.set_log(logged).unwrap();
    writer.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = writer.session("APP");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    drop(s);
    let records: Vec<Result<(Lsn, Vec<u8>)>> = group.read_from(Lsn(0)).collect();
    let last = Standby::replay(&f.db, &mut records.into_iter()).unwrap();
    assert!(last > Lsn(0));
    assert!(!Standby::awaits_state(&f.db));
    assert_ne!(catalogs(&node), kept, "its files given up");
    assert!(!node.exists(&Path::new("/db").join(REMADE)).unwrap(), "the mark taken out");
    assert_eq!(rows(&f.db.session("APP"), "SELECT K FROM T"), Ok(vec!["1".to_owned()]));
}
