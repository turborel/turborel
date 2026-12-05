//! State transfer (RULES.md D57). An export crosses in frames, a request
//! at a time. It crosses through the built-in whole-files transfer, and
//! through the page-difference transfer, which takes only what differs
//! from the fetcher's own files. The simulator's replicas fetch state once
//! behind what the others retain, their drivers fetching it as their
//! consensus asks and installing it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use turborel::db::{Database, ExportedFile, MEMBER, OpenOptions, Standby, StateSource, record_member_file};
use turborel::disk::io::{FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result};
use turborel::files::FileOwner;
use turborel::plugin::payload::replication::{file_owner_name, file_owner_of};
use turborel_replication::{ANSWER, BLOCK, Fetching, PIECE, PageDifferences, REQUEST, ReplicaId, StateTransfer, WholeFiles};
use turborel_test_support::database::rows;
use turborel_test_support::replication::Make;
use turborel_test_support::replication::sim::plans;
use turborel_test_support::replication::sim::{simulate, simulate_databases};

use crate::common::make_vr;

const PRIMARY: ReplicaId = ReplicaId(1);
const BACKUP: ReplicaId = ReplicaId(2);

/// A database in `fs` at `dir`, with `rows` rows of T committed and a
/// checkpoint taken.
pub(crate) fn filled(fs: &Arc<dyn FileSystem>, dir: &str, rows: i32) -> Database {
    let db = Database::new();
    db.open_files(fs, Path::new(dir), &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, S CHAR(200))").unwrap();
    let s = db.session("APP");
    for k in 0_i32..rows {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'row {k}')")).unwrap();
    }
    s.commit().unwrap();
    drop(s);
    db.checkpoint().unwrap();
    db
}

/// Drives `fetch` to its end against `serving`, which answers out of
/// `export` numbered 7. The second answer is lost. The third request is
/// answered once as of export 8 first. Each answer taken is tried first as
/// another fetch's and as a malformed one. It returns how many requests
/// crossed.
fn crossed(fetch: &mut dyn Fetching, serving: &dyn StateTransfer, export: &mut dyn StateSource) -> u32 {
    let (mut requests, mut lost, mut changed, mut done) = (0_u32, false, false, false);
    while !done {
        let Some(request) = fetch.request() else {
            fetch.waited();
            continue;
        };
        assert_eq!(request[0], REQUEST);
        requests += 1;
        let answer = serving.serve(export, (BACKUP, 7_u64), &request).unwrap().expect("a request is answered");
        assert_eq!(answer[0], ANSWER);
        if requests == 2_u32 && !lost {
            lost = true;
            continue;
        }
        if requests == 3_u32 && !changed {
            changed = true;
            let of_another = serving.serve(export, (BACKUP, 8_u64), &request).unwrap().unwrap();
            assert!(!fetch.take(&of_another).unwrap(), "another export's piece");
            assert_eq!(fetch.request().map(|r| r[9]), Some(1_u8), "the manifest asked again");
            continue;
        }
        let mut other = answer.clone();
        other[1] ^= 1;
        assert!(!fetch.take(&other).unwrap(), "another fetch's");
        assert_eq!(fetch.take(&[ANSWER, 0, 0]).err().map(|e| e.code), Some(Code::Connection), "malformed");
        done = fetch.take(&answer).unwrap();
    }
    requests
}

/// Verifies: [EXTENSION] RULES.md D57. In the whole-files transfer a fetch
/// asks for the manifest, then each file piece by piece. Each request is
/// answered out of the export with one frame, both beginning with their
/// tags. An answer lost is asked for again after a few ticks. One of
/// another fetch, or malformed, changes nothing. A piece of another export
/// restarts the fetch from the manifest. What is fetched has the export's
/// image, files and bytes, and a following database installs it. A fetch
/// not done gives no export (SQLCODE -910).
#[test]
fn whole_files_cross_a_request_at_a_time() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 30000_i32);
    let mut export = source.export().unwrap();
    let (serving, fetching) =
        (WholeFiles::new(Arc::clone(&fs), PathBuf::from("/serving")), WholeFiles::new(Arc::clone(&fs), PathBuf::from("/transfer")));
    assert_eq!(serving.name(), "whole files");
    let mut fetch = fetching.begin(PRIMARY).unwrap();
    assert_eq!(Box::new(fetching.begin(PRIMARY).unwrap()).fetched().err().map(|e| e.code), Some(Code::Api), "not done");
    let requests = crossed(&mut *fetch, &serving, &mut *export);
    assert!(requests >= 7_u32, "{requests} requests: the manifest twice, three pieces at least, and those asked again");
    assert_eq!(serving.serve(&mut *export, (BACKUP, 7_u64), b"not a request").unwrap(), None);
    let fetched = fetch.fetched().unwrap();
    assert_eq!(fetched.image(), export.image());
    assert_eq!(fetched.files().len(), export.files().len());
    for (theirs, mine) in fetched.files().iter().zip(export.files()) {
        assert_eq!((theirs.within.clone(), theirs.length, &theirs.owner), (mine.within.clone(), mine.length, &mine.owner));
        assert!(theirs.path.starts_with("/transfer"), "{:?}", theirs.path);
    }
    drop(export);
    let follower = Database::new();
    follower.open_following(&fs, Path::new("/follower"), &OpenOptions::default()).unwrap();
    Standby::import(&follower, fetched).unwrap();
    assert_eq!(rows(&follower.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["30000".into()]));
    assert_eq!(rows(&follower.session("APP"), "SELECT S FROM T WHERE K = 29999"), Ok(vec![format!("{:200}", "row 29999")]));
}

/// An export of files of every owner, each holding its own number.
struct Owned {
    files: Vec<ExportedFile>,
}

impl Owned {
    /// Its owners, in its files' order.
    const OWNERS: [&str; 6] = ["", "log", "spill", "server", "unknown", "plugins/P"];

    /// One file of each owner.
    fn new() -> Owned {
        let files = Self::OWNERS.iter().enumerate().map(|(i, name)| ExportedFile {
            path: PathBuf::new(),
            within: PathBuf::from(format!("f{i}")),
            length: 1,
            owner: file_owner_of(name).unwrap(),
        });
        Owned { files: files.collect() }
    }
}

impl StateSource for Owned {
    fn image(&self) -> &[u8] {
        b"image"
    }
    fn files(&self) -> &[ExportedFile] {
        &self.files
    }
    fn read(&mut self, file: usize, at: u64, into: &mut [u8]) -> Result<usize> {
        let byte = u8::try_from(file).unwrap_or(u8::MAX);
        let Some(first) = into.first_mut().filter(|_| at == 0) else { return Ok(0) };
        *first = byte;
        Ok(1)
    }
}

/// Verifies: [EXTENSION] RULES.md D57. A manifest carries each file's
/// owner, the database's, the log's, a spill area's, a server's, none
/// known, or a plug-in's, and a fetch through either built-in transfer
/// gives each file the owner the export gave it. A plug-in's name is
/// carried as its directory is, so a plug-in named as another kind is
/// still a plug-in's, and an owner of no kind is refused as malformed
/// (SQLCODE -919).
#[test]
fn a_transfer_keeps_each_files_owner() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let transfers: [Box<dyn StateTransfer>; 2] = [
        Box::new(WholeFiles::new(Arc::clone(&fs), PathBuf::from("/whole"))),
        Box::new(PageDifferences::new(Arc::clone(&fs), Path::new("/pages"))),
    ];
    let mut source = Owned::new();
    let owners: Vec<FileOwner> = source.files.iter().map(|f| f.owner.clone()).collect();
    assert_eq!(owners[1..5], [FileOwner::Log, FileOwner::Spill, FileOwner::Server, FileOwner::Unknown]);
    for transfer in &transfers {
        let mut fetch = transfer.begin(PRIMARY).unwrap();
        loop {
            let Some(request) = fetch.request() else {
                fetch.waited();
                continue;
            };
            let answer = transfer.serve(&mut source, (BACKUP, 7_u64), &request).unwrap().unwrap();
            if fetch.take(&answer).unwrap() {
                break;
            }
        }
        let fetched = fetch.fetched().unwrap();
        let got: Vec<FileOwner> = fetched.files().iter().map(|f| f.owner.clone()).collect();
        assert_eq!(got, owners, "{}", transfer.name());
    }
    let named_log = FileOwner::Plugin("log".into());
    assert_eq!(file_owner_of(&file_owner_name(&named_log)).unwrap(), named_log);
    for refused in ["other", "plugins/", "plugins"] {
        assert_eq!(file_owner_of(refused).err().map(|e| e.code), Some(Code::Connection), "{refused}");
    }
}

/// Every file under `from` of `fs` copied under `to`, directories made.
fn copy_tree(fs: &Arc<dyn FileSystem>, from: &Path, to: &Path) {
    fs.create_dir_all(to).unwrap();
    for path in fs.read_dir(from).unwrap() {
        let target = to.join(path.strip_prefix(from).unwrap());
        if fs.open(&path, OpenMode::ReadOnly).is_err() {
            copy_tree(fs, &path, &target);
            continue;
        }
        let source = fs.open(&path, OpenMode::ReadOnly).unwrap();
        let mut bytes = vec![0; usize::try_from(source.size().unwrap()).unwrap()];
        source.read_exact_at(&mut bytes, 0).unwrap();
        fs.open(&target, OpenMode::CreateNew).unwrap().write_all_at(&bytes, 0).unwrap();
    }
}

/// The bytes of file `file` of `source`, whole.
fn whole(source: &mut dyn StateSource, file: usize) -> Vec<u8> {
    let length = usize::try_from(source.files()[file].length).unwrap();
    let (mut bytes, mut at) = (vec![0; length], 0_usize);
    while at < length {
        let read = source.read(file, u64::try_from(at).unwrap(), &mut bytes[at..]).unwrap();
        assert!(read > 0_usize);
        at += read;
    }
    bytes
}

/// Verifies: [EXTENSION] RULES.md D57. In the page-difference transfer a
/// database behind the export, a copy of the same database at an earlier
/// checkpoint, fetches the manifest, then each file's summary of block
/// hashes. It asks only for the runs of blocks that differ from its own,
/// far fewer than the file's blocks, and copies the rest from its own
/// file. It bears the same losses as whole files bear. What is fetched is
/// the export byte for byte, and the database behind installs it, holding
/// every row. A database with none of the files fetches them whole.
#[test]
fn page_differences_fetch_only_what_differs() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    filled(&fs, "/source", 20000_i32).close().unwrap();
    copy_tree(&fs, Path::new("/source"), Path::new("/behind"));
    // The copy is a member's behind the source, as its member file records
    // (RULES.md D3670).
    record_member_file(&*fs, Path::new("/behind"), MEMBER).unwrap();
    let source = Database::new();
    source.open_files(&fs, Path::new("/source"), &OpenOptions::default()).unwrap();
    let s = source.session("APP");
    for k in 20000_i32..30000_i32 {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'row {k}')")).unwrap();
    }
    s.commit().unwrap();
    drop(s);
    source.checkpoint().unwrap();
    let mut export = source.export().unwrap();
    let (serving, fetching) =
        (PageDifferences::new(Arc::clone(&fs), Path::new("/serving")), PageDifferences::new(Arc::clone(&fs), Path::new("/behind")));
    assert_eq!(serving.name(), "page differences");
    let mut fetch = fetching.begin(PRIMARY).unwrap();
    let requests = crossed(&mut *fetch, &serving, &mut *export);
    let data = export.files().iter().position(|f| f.within == Path::new("data")).unwrap();
    let blocks = u32::try_from(export.files()[data].length.div_ceil(u64::try_from(BLOCK).unwrap())).unwrap();
    assert!(blocks > 8_u32 && requests < blocks, "{requests} requests for {blocks} blocks of the data file");
    let mut fetched = fetch.fetched().unwrap();
    assert_eq!(fetched.image(), export.image());
    for file in 0..export.files().len() {
        assert_eq!(whole(&mut *fetched, file), whole(&mut *export, file), "file {file}");
    }
    drop(export);
    let behind = Database::new();
    behind.open_following(&fs, Path::new("/behind"), &OpenOptions::default()).unwrap();
    assert_eq!(rows(&behind.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["20000".into()]), "behind, before the install");
    Standby::import(&behind, fetched).unwrap();
    assert_eq!(rows(&behind.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["30000".into()]));
    assert_eq!(rows(&behind.session("APP"), "SELECT S FROM T WHERE K = 29999"), Ok(vec![format!("{:200}", "row 29999")]));

    let mut again = source.export().unwrap();
    let empty = PageDifferences::new(Arc::clone(&fs), Path::new("/nothing"));
    let mut whole_fetch = empty.begin(PRIMARY).unwrap();
    let asked = crossed(&mut *whole_fetch, &serving, &mut *again);
    let pieces = u32::try_from(again.files()[data].length.div_ceil(u64::try_from(PIECE).unwrap())).unwrap();
    assert!(asked > pieces, "{asked} requests: every block fetched, in runs of a piece, {pieces} of them for the data file");
    let mut whole_fetched = whole_fetch.fetched().unwrap();
    assert_eq!(whole(&mut *whole_fetched, data), whole(&mut *again, data));
}

/// Verifies: [EXTENSION] RULES.md D57. Replicas keeping little of the
/// log, through crashes keeping each down a while, fetch state transfers
/// of the others and converge all the same, holding what the primary
/// holds. This holds of modelled databases, and of real ones kept in files.
#[test]
fn replicas_behind_the_log_fetch_state_and_converge() {
    let make: Make = Arc::new(make_vr);
    let mut transfers = 0_u64;
    let mut failures = Vec::new();
    for seed in 0..20_u64 {
        match simulate(seed, &plans::retaining(), &make) {
            Ok(report) => transfers += report.transfers,
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    assert!(transfers > 0_u64, "no state transfer in 20 seeds");
    let mut with_files = 0_u64;
    for seed in 0..4_u64 {
        let report = simulate_databases(seed, &plans::retaining(), &make).unwrap();
        with_files += report.replication.transfers;
        assert_eq!(report.compared, 2_usize);
    }
    assert!(with_files > 0_u64, "no state transfer of a real database in 4 seeds");
}
