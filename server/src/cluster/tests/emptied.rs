//! A page node's seed settings emptied once their seed is done (RULES.md
//! D3980): a range made new after is empty, a node started again under
//! the same settings seeds nothing, and a seed cut short by a crash is
//! done again before they are emptied. Each runs in a cluster OPEN and in
//! one CLOSED to certificates naming no role (RULES.md D3760).

use std::sync::{Arc, Mutex};

use tokio::runtime::Runtime;
use turborel::backup::DirectoryTarget;
use turborel::db::{Database, OpenOptions};
use turborel::diagnostics::{Diagnostics, Event};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::value::Value;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;
use turborel_test_support::tls::{Pki, pki};

use super::super::logs::LogNode;
use super::super::pages::{PageNode, PagesConfig, RangeState, records, seed_held};
use super::super::stores::RangeStores;
use super::super::{kept_ranges, seed_of};
use super::closed::closed_logs;
use super::nodes::{LogNodes, TICK};
use super::roled::presenting;
use super::seeded::source;
use super::{addresses, configured, eventually, listening_at, log_node, node_ports};
use crate::settings::REPLICATION_TLS;
use crate::settings::cluster::{CLOSED, RANGES, SEED_ARCHIVE, SEED_BACKUP};

/// What a page node tells of its seeds and drops, in order: `restored N`
/// for range N seeded, `undone` for a seed cut short undone, `emptied [N,
/// ...]` for its seed settings emptied, and `drops emptied [N, ...]` for
/// its CLUSTER.DROP_RANGES emptied.
#[derive(Clone, Default)]
pub(super) struct Told(Arc<Mutex<Vec<String>>>);

impl Diagnostics for Told {
    fn event(&self, event: &Event) {
        let told = if let Event::Restored(done) = event {
            format!("restored {}", done.range)
        } else if let Event::SeedSettingsEmptied(ranges) = event {
            format!("emptied {ranges:?}")
        } else if let Event::DropSettingsEmptied(ranges) = event {
            format!("drops emptied {ranges:?}")
        } else if let Event::Failed(e) = event
            && e.msg.contains("seed was cut short")
        {
            "undone".to_owned()
        } else {
            return;
        };
        self.0.lock().unwrap().push(told);
    }
}

impl Told {
    /// What was told so far.
    pub(super) fn now(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

/// Three log nodes, OPEN or CLOSED, the address a page node listens at,
/// and a database of its own backed up and archived to seed from.
pub(super) struct Cluster {
    pub(super) scratch: Scratch,
    runtime: Runtime,
    pub(super) logs: Vec<LogNode>,
    nodes: LogNodes,
    listen: String,
    /// The authority of every certificate, if CLOSED.
    authority: Option<Pki>,
    /// The seed settings, the backup's and the archive's.
    seed: [(&'static str, String); 2],
}

impl Cluster {
    /// The cluster of `name`, CLOSED if `closed`.
    pub(super) fn new(name: &str, closed: bool) -> Cluster {
        let scratch = Scratch::new(name);
        let runtime = crate::runtime::runtime(Some(2)).unwrap();
        let authority = closed.then(|| pki(name));
        let (logs, nodes) = if let Some(authority) = &authority {
            closed_logs(&scratch, &runtime, authority)
        } else {
            let nodes = addresses(&node_ports(3));
            ((1..=3).map(|me| log_node(&scratch, &runtime, (me, &nodes)).0).collect(), nodes)
        };
        let listen = listening_at(&format!("localhost:{}", node_ports(1)[0]));
        let (backup, archive) = source(&scratch);
        Cluster { scratch, runtime, logs, nodes, listen, authority, seed: [(SEED_BACKUP, backup), (SEED_ARCHIVE, archive)] }
    }

    /// The page node's database as it starts, of a certificate of role
    /// pages if CLOSED, its settings naming `ranges` and the seed, as
    /// `--set` gives them at each start, and OWNER its owner.
    fn page_db(&self, ranges: &str) -> Database {
        self.node_db(ranges, true)
    }

    /// The page node's database as `page_db` makes it, naming the seed
    /// only if `seeded`.
    pub(super) fn node_db(&self, ranges: &str, seeded: bool) -> Database {
        let db = match &self.authority {
            Some(authority) => presenting(authority, "pages", &["turborel:role:pages"], CLOSED),
            None => configured(&[(REPLICATION_TLS, "OFF")]),
        };
        db.set_setting(RANGES, &Value::Char(ranges.into())).unwrap();
        for (name, value) in self.seed.iter().filter(|_| seeded) {
            db.set_setting(name, &Value::Char(value.as_str().into())).unwrap();
        }
        let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        db.open_files(&fs, std::path::Path::new("/pages"), &OpenOptions::default()).unwrap();
        db.create_user("OWNER", b"x").unwrap();
        db.set_owner("OWNER").unwrap();
        db
    }

    /// A page node started over `db` as `turboreld` starts one, telling
    /// `told`, its store and its records kept across starts.
    pub(super) fn pages(&self, db: &Database, told: &Told) -> PageNode {
        db.set_diagnostics(Box::new(told.clone())).unwrap();
        let store = DirectoryTarget::new("store", &self.scratch.path("store")).unwrap();
        let config = PagesConfig {
            listen: self.listen.clone(),
            ranges: kept_ranges(db).unwrap(),
            log_nodes: self.nodes.clone(),
            tick: TICK,
            log_wait: std::time::Duration::from_secs(10),
            keep_seconds: 3600,
            request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
            cache_bytes: 16 << 20,
            seed: seed_of(db).unwrap(),
            records: Some(self.records()),
        };
        PageNode::start(db, self.runtime.handle(), Arc::new(RangeStores::new(Arc::new(store), "store")), config).unwrap()
    }

    /// The directory of the page node's records, kept across starts.
    pub(super) fn records(&self) -> std::path::PathBuf {
        records(&self.scratch.path("pages"))
    }

    /// Stops the log nodes.
    pub(super) fn stop(&self) {
        for node in &self.logs {
            node.stop();
        }
    }
}

/// The seed settings `db` shows its owner in INFORMATION_SCHEMA.SETTINGS
/// as not empty, by name.
fn seed_settings_shown(db: &Database) -> Vec<String> {
    let sql = "SELECT TRIM(SETTING_NAME) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME LIKE 'CLUSTER.SEED%' \
               AND COALESCE(SETTING_VALUE, 'unseen') NOT IN ('', '0') ORDER BY SETTING_NAME";
    rows(&db.session("OWNER"), sql).unwrap()
}

/// Whether `db` comes to show its seed settings empty and `told` to end
/// with their emptying told, which follows it.
fn emptied(db: &Database, told: &Told) -> bool {
    eventually(|| seed_settings_shown(db).is_empty() && told.now().last().is_some_and(|last| last.starts_with("emptied")))
}

/// The rows of T in range `range` of `pages`, or none if it holds no T.
fn keys(pages: &PageNode, range: u64) -> Option<Vec<String>> {
    rows(&pages.database(range)?.session("APP"), "SELECT K FROM T ORDER BY K").ok()
}

/// Every row of the backup and the archive.
const ALL: [&str; 6] = ["1", "2", "3", "4", "5", "6"];

/// Ranges `first` and `first + 1` made new in one change under the seed,
/// the seed of the second held, then range `first + 2` added, and range
/// `first + 3` under the seed set again, as the tests below say, OPEN or
/// CLOSED.
fn added_after_a_seed(name: &str, closed: bool, first: u64) {
    let (one, two, three) = (first, first.saturating_add(1), first.saturating_add(2));
    let c = Cluster::new(name, closed);
    let (db, told) = (c.page_db(&format!("{one},{two}")), Told::default());
    seed_held::hold(two);
    let pages = c.pages(&db, &told);
    assert!(eventually(|| pages.replayed(one).is_some()), "range {one} is seeded: {:?}", pages.failure(one));
    assert!(eventually(|| pages.states().contains(&(two, RangeState::Seeding))), "range {two} is seeding");
    std::thread::sleep(TICK.saturating_mul(10));
    assert_eq!(seed_settings_shown(&db), ["CLUSTER.SEED_ARCHIVE", "CLUSTER.SEED_BACKUP"], "kept while range {two} is seeded");
    seed_held::release(two);
    assert!(emptied(&db, &told), "emptied once both are seeded: {:?}", told.now());
    assert_eq!(keys(&pages, one).unwrap(), ALL, "range {one} seeded");
    assert_eq!(keys(&pages, two).unwrap(), ALL, "range {two} seeded");
    let mut seeded = told.now();
    assert_eq!(seeded.pop(), Some(format!("emptied [{one}, {two}]")), "told last, naming both");
    seeded.sort();
    assert_eq!(seeded, [format!("restored {one}"), format!("restored {two}")]);

    db.set_setting(RANGES, &Value::Char(format!("{one},{two},{three}").into())).unwrap();
    assert!(eventually(|| pages.replayed(three).is_some()), "range {three} is made: {:?}", pages.failure(three));
    assert_eq!(keys(&pages, three), None, "range {three} is made empty");
    assert_eq!(told.now().len(), 3, "nothing more told: {:?}", told.now());
    seeded_again(&c, (&db, &pages, &told), first);
    pages.stop();
    c.stop();
}

/// The seed settings of `c` set again in the page node's `db`, and range
/// `first + 3` named, which `pages` seeds, telling `told`, as
/// `added_after_a_seed` says.
fn seeded_again(c: &Cluster, (db, pages, told): (&Database, &PageNode, &Told), first: u64) {
    let four = first.saturating_add(3);
    for (setting, value) in &c.seed {
        db.set_setting(setting, &Value::Char(value.as_str().into())).unwrap();
    }
    let named: Vec<String> = (first..=four).map(|range| range.to_string()).collect();
    db.set_setting(RANGES, &Value::Char(named.join(",").into())).unwrap();
    assert!(emptied(db, told) && eventually(|| told.now().len() == 5), "emptied again: {:?}", told.now());
    assert_eq!(keys(pages, four).unwrap(), ALL, "set again, the seed seeds range {four}");
    assert_eq!(told.now()[3..], [format!("restored {four}"), format!("emptied [{four}]")]);
}

/// Verifies: [EXTENSION] RULES.md D3600, D3980. A page node starts with
/// its seed settings naming a backup and the archive and CLUSTER.RANGES
/// two ranges made new, the second's seed held. While it is seeded the
/// settings stay as set. Let go, both ranges hold every row, and the node
/// empties the settings, which INFORMATION_SCHEMA.SETTINGS shows empty,
/// telling `seed_settings_emptied` naming both after both restores. A
/// range named after is made empty, and nothing more is told. The seed
/// settings set again are a new seed. The ranges seeded before do not
/// empty them, the range named next is seeded, and they are emptied
/// again, naming it alone.
///
/// Regression test (R-TEST-7). The settings kept their values after the
/// seed, so a range made new later was restored from the same backup.
#[test]
fn a_range_made_new_after_a_seed_is_empty() {
    added_after_a_seed("emptied_added", false, 41);
}

/// Verifies: [EXTENSION] RULES.md D3760, D3881, D3980. As
/// `a_range_made_new_after_a_seed_is_empty`, in a cluster CLOSED, the
/// page node's certificate of role pages.
///
/// Regression test (R-TEST-7), as that test says.
#[test]
fn a_range_made_new_after_a_seed_is_empty_closed() {
    added_after_a_seed("emptied_added_closed", true, 51);
}

/// A page node seeding range `first`, then started again under the same
/// seed settings naming range `first + 1` too, as the tests below say.
fn started_again_after_a_seed(name: &str, closed: bool, first: u64) {
    let (one, two) = (first, first.saturating_add(1));
    let c = Cluster::new(name, closed);
    let (db, told) = (c.page_db(&one.to_string()), Told::default());
    let pages = c.pages(&db, &told);
    assert!(emptied(&db, &told), "emptied: {:?}", told.now());
    assert_eq!(told.now(), [format!("restored {one}"), format!("emptied [{one}]")]);
    pages.stop();
    drop(pages);

    let (again, heard) = (c.page_db(&format!("{one},{two}")), Told::default());
    let restarted = c.pages(&again, &heard);
    assert_eq!(seed_settings_shown(&again), Vec::<String>::new(), "emptied as it starts");
    assert!(eventually(|| restarted.replayed(one).is_some() && restarted.replayed(two).is_some()), "both opened");
    assert_eq!(keys(&restarted, one).unwrap(), ALL, "range {one} as it was");
    assert_eq!(keys(&restarted, two), None, "range {two} is made empty");
    assert_eq!(heard.now(), [format!("emptied [{one}]")], "nothing seeded again");
    restarted.stop();
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D3980. A page node seeds a range and
/// empties its seed settings. Started again with the same settings, as
/// `--set` or its configuration file gives them at each start, it finds
/// in its record that their seed is done, so it empties them as it starts
/// and tells it, naming the range seeded before. A range it names now is
/// made empty, and the range seeded holds what it held, seeded no more.
///
/// Regression test (R-TEST-7). The settings were never emptied, and a
/// start gives them again, so each range made new was seeded.
#[test]
fn a_page_node_started_again_after_a_seed_seeds_nothing() {
    started_again_after_a_seed("emptied_restart", false, 61);
}

/// Verifies: [EXTENSION] RULES.md D3760, D3980. As
/// `a_page_node_started_again_after_a_seed_seeds_nothing`, in a cluster
/// CLOSED.
///
/// Regression test (R-TEST-7), as that test says.
#[test]
fn a_page_node_started_again_after_a_seed_seeds_nothing_closed() {
    started_again_after_a_seed("emptied_restart_closed", true, 71);
}

/// A page node crashed while seeding range `range`, then started again
/// under the same seed settings, as the tests below say.
fn crashed_while_seeding(name: &str, closed: bool, range: u64) {
    let c = Cluster::new(name, closed);
    let (db, told) = (c.page_db(&range.to_string()), Told::default());
    seed_held::hold(range);
    seed_held::crash(range);
    let pages = c.pages(&db, &told);
    assert!(eventually(|| pages.states() == [(range, RangeState::Seeding)]), "range {range} is seeding");
    seed_held::release(range);
    assert!(eventually(|| !seed_held::crashing(range)), "the seed crashed");
    pages.stop();
    drop(pages);
    assert_eq!(seed_settings_shown(&db), ["CLUSTER.SEED_ARCHIVE", "CLUSTER.SEED_BACKUP"], "kept after a crash");
    assert_eq!(told.now(), Vec::<String>::new());

    let (again, heard) = (c.page_db(&range.to_string()), Told::default());
    seed_held::hold(range);
    let restarted = c.pages(&again, &heard);
    let seeding = || restarted.states() == [(range, RangeState::Seeding)];
    assert!(eventually(seeding), "seeded anew: {:?}", restarted.failure(range));
    std::thread::sleep(TICK.saturating_mul(10));
    assert_eq!(seed_settings_shown(&again), ["CLUSTER.SEED_ARCHIVE", "CLUSTER.SEED_BACKUP"], "kept while seeded anew");
    seed_held::release(range);
    assert!(emptied(&again, &heard), "emptied: {:?}", heard.now());
    assert_eq!(keys(&restarted, range).unwrap(), ALL, "every row, once");
    assert_eq!(heard.now(), ["undone".to_owned(), format!("restored {range}"), format!("emptied [{range}]")]);
    restarted.stop();
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D3600, D3980. A page node's seed of a
/// range crashes after its claim and before its records, the group made
/// and the seed's path in the store, and the node stops. Its seed
/// settings are not emptied and nothing is told. Started again under the
/// same settings, it undoes the seed cut short and seeds the range anew.
/// While that seed is held the settings stay as set. Let go, the range
/// holds every row, and only then are the settings emptied, told after
/// the restore.
#[test]
fn a_seed_cut_short_by_a_crash_is_done_before_the_settings_are_emptied() {
    crashed_while_seeding("emptied_crash", false, 81);
}

/// Verifies: [EXTENSION] RULES.md D3760, D3881, D3980. As
/// `a_seed_cut_short_by_a_crash_is_done_before_the_settings_are_emptied`,
/// in a cluster CLOSED, the seed anew claiming the range under the page
/// node's certificate once the one cut short is dropped.
#[test]
fn a_seed_cut_short_by_a_crash_is_done_before_the_settings_are_emptied_closed() {
    crashed_while_seeding("emptied_crash_closed", true, 91);
}
