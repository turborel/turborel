//! The robustness of state transfer (RULES.md D57). Each request a fetch
//! makes and each answer served, of the whole-files and the
//! page-difference transfers, cut short at any byte, is refused as a
//! malformed frame. One of a part no transfer has is not answered or is
//! refused. A manifest naming a file outside the directory is refused.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{ExportedFile, StateSource};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result};
use turborel::files::FileOwner;
use turborel_replication::{Fetching, PageDifferences, ReplicaId, StateTransfer, WholeFiles};

use crate::transfer::filled;

/// The replica serving, which a fetch begins from.
const PRIMARY: ReplicaId = ReplicaId(1);
/// The replica fetching, which the serving replica answers.
const BACKUP: ReplicaId = ReplicaId(2);
/// The place of a request's part, after its tag and its fetch's number.
const ASKED_AT: usize = 9;
/// The place of an answer's part, after its tag, its fetch's number and
/// its export's.
const ANSWERED_AT: usize = 17;
/// The steps of a fetch taken, the manifest and the pieces after it.
const STEPS: usize = 6;

/// That `frame`, cut short at any byte, is refused by `read` as a
/// malformed frame received.
fn cut_short<T: std::fmt::Debug>(frame: &[u8], mut read: impl FnMut(&[u8]) -> turborel::error::Result<T>) {
    for end in 0..frame.len() {
        assert_eq!(read(&frame[..end]).err().map(|e| e.code), Some(Code::Connection), "cut at {end} of {}", frame.len());
    }
}

/// `STEPS` steps of `fetch` from `serving`, out of `export`. Each request
/// and answer is refused cut short. A request of no part is not answered,
/// and an answer of no part is refused.
fn each_step_refused_cut_short(fetch: &mut dyn Fetching, serving: &dyn StateTransfer, export: &mut dyn StateSource) {
    for _ in 0..STEPS {
        let Some(request) = fetch.request() else {
            fetch.waited();
            continue;
        };
        cut_short(&request, |cut| serving.serve(export, (BACKUP, 7), cut));
        let mut unknown = request.clone();
        unknown[ASKED_AT] = 99;
        assert_eq!(serving.serve(export, (BACKUP, 7), &unknown).unwrap(), None, "a request of no part");
        let answer = serving.serve(export, (BACKUP, 7), &request).unwrap().unwrap();
        cut_short(&answer, |cut| fetch.take(cut));
        let mut strange = answer.clone();
        strange[ANSWERED_AT] = 99;
        assert!(fetch.take(&strange).is_err(), "an answer of no part");
        if fetch.take(&answer).unwrap() {
            break;
        }
    }
}

/// Verifies: [DESIGN] RULES.md D57. Robustness. The whole-files transfer
/// refuses a request or an answer cut short at any byte, of the manifest
/// and of pieces alike, answers no request of a part it has not, and
/// refuses an answer of one.
#[test]
fn whole_files_frames_cut_short_are_refused() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 100_i32);
    let mut export = source.export().unwrap();
    let serving = WholeFiles::new(Arc::clone(&fs), "/serving".into());
    let mut fetch = WholeFiles::new(Arc::clone(&fs), "/transfer".into()).begin(PRIMARY).unwrap();
    each_step_refused_cut_short(&mut *fetch, &serving, &mut *export);
}

/// Verifies: [DESIGN] RULES.md D57. Robustness. The page-difference
/// transfer refuses a request or an answer cut short at any byte, of the
/// manifest, of summaries and of runs alike, answers no request of a part
/// it has not, and refuses an answer of one.
#[test]
fn page_difference_frames_cut_short_are_refused() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = filled(&fs, "/source", 100_i32);
    let mut export = source.export().unwrap();
    let serving = PageDifferences::new(Arc::clone(&fs), Path::new("/serving"));
    let mut fetch = PageDifferences::new(Arc::clone(&fs), Path::new("/nothing")).begin(PRIMARY).unwrap();
    each_step_refused_cut_short(&mut *fetch, &serving, &mut *export);
}

/// An export of no image that lists the files given, each empty.
struct Listing(Vec<ExportedFile>);

impl StateSource for Listing {
    fn image(&self) -> &[u8] {
        &[]
    }
    fn files(&self) -> &[ExportedFile] {
        &self.0
    }
    fn read(&mut self, _file: usize, _at: u64, _into: &mut [u8]) -> Result<usize> {
        Ok(0)
    }
}

/// Verifies: [DESIGN] RULES.md D57. Robustness. A manifest that lists a
/// file by a path with `..` in it, or from the root, is refused as a
/// malformed frame, so a peer cannot have a file put outside the
/// database's directory. A path of names is taken. Regression test
/// (R-TEST-7). The fetch took any path the manifest listed, and the
/// install joined it to the directory.
#[test]
fn a_manifest_naming_a_file_outside_the_directory_is_refused() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let serving = WholeFiles::new(Arc::clone(&fs), "/serving".into());
    for (within, taken) in [("base/1", true), ("../escape", false), ("base/../../escape", false), ("/etc/escape", false)] {
        let file = ExportedFile { path: "/source/f".into(), within: within.into(), length: 0, owner: FileOwner::Database };
        let mut export = Listing(vec![file]);
        let mut fetch = WholeFiles::new(Arc::clone(&fs), "/transfer".into()).begin(PRIMARY).unwrap();
        let request = fetch.request().unwrap();
        let answer = serving.serve(&mut export, (BACKUP, 7), &request).unwrap().unwrap();
        let took = fetch.take(&answer);
        assert_eq!(took.is_ok(), taken, "{within}: {took:?}");
        if !taken {
            assert_eq!(took.err().map(|e| e.code), Some(Code::Connection), "{within}");
        }
    }
}
