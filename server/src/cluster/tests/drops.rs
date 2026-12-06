//! A page node's CLUSTER.DROP_RANGES emptied once its drop is done
//! (RULES.md D3981): a range made new since under a dropped number is not
//! dropped again, nor refused, by a start giving the setting again, and a
//! drop cut short by a crash is finished before the setting is emptied.
//! Each runs in a cluster OPEN and in one CLOSED to certificates naming
//! no role (RULES.md D3760).

use turborel::db::Database;
use turborel::error::Code;
use turborel::value::Value;

use super::super::dropped_ranges;
use super::super::pages::{PageNode, drop_cut, drops_before};
use super::emptied::{Cluster, Told};
use super::eventually;
use super::nodes::TICK;
use super::restarted::named_under;
use crate::settings::cluster::{DROP_RANGES, RANGES};

impl Cluster {
    /// A page node started again over `db` as `turboreld` starts one, its
    /// drops done before emptied first, telling `told`.
    fn started(&self, db: &Database, told: &Told) -> PageNode {
        db.set_diagnostics(Box::new(told.clone())).unwrap();
        drops_before(db, &self.records()).unwrap();
        self.pages(db, told)
    }

    /// Whether every log node holds range `range`'s group, if `held`, or
    /// none does.
    fn held(&self, range: u64, held: bool) -> bool {
        self.logs.iter().all(|node| node.groups().contains(&range) == held)
    }

    /// Whether the store holds pages of range `range`.
    fn stored(&self, range: u64) -> bool {
        named_under(&self.scratch.path("store"), &format!("range{range}"))
    }

    /// Whether the store keeps a directory of range `range`, as a `dir:`
    /// store keeps one for its objects.
    fn spaced(&self, range: u64) -> bool {
        self.scratch.path("store").join("turborel").join(format!("range{range}")).exists()
    }
}

/// The page node's database as it starts, naming `ranges` kept and
/// `dropped` dropped, as `--set` gives them at each start.
fn node_db(c: &Cluster, ranges: &str, dropped: &str) -> Database {
    let db = c.node_db(ranges, false);
    db.set_setting(DROP_RANGES, &Value::Char(dropped.into())).unwrap();
    db
}

/// Whether `db` comes to name no range dropped and `told` to end with
/// CLUSTER.DROP_RANGES emptied, naming `ranges`.
fn drops_emptied(db: &Database, told: &Told, ranges: &[u64]) -> bool {
    let last = format!("drops emptied {ranges:?}");
    eventually(|| dropped_ranges(db).unwrap().is_empty() && told.now().last() == Some(&last))
}

/// Range `first + 1` dropped, made new again, and the node started again
/// with the drop named, as the tests below say.
fn dropped_then_made_new(name: &str, closed: bool, first: u64) {
    let (one, two) = (first, first.saturating_add(1));
    let both = format!("{one},{two}");
    let c = Cluster::new(name, closed);
    let (db, told) = (node_db(&c, &both, ""), Told::default());
    let pages = c.started(&db, &told);
    assert!(eventually(|| pages.replayed(one).is_some() && pages.replayed(two).is_some()), "both opened: {:?}", pages.failure(two));
    db.set_setting(RANGES, &Value::Char(one.to_string().into())).unwrap();
    db.set_setting(DROP_RANGES, &Value::Char(two.to_string().into())).unwrap();
    assert!(drops_emptied(&db, &told, &[two]), "emptied once dropped: {:?}", told.now());
    assert!(c.held(two, false) && !c.stored(two), "range {two} is dropped whole before");
    assert!(!c.spaced(two), "its directories gone from the store too");
    db.set_setting(RANGES, &Value::Char(both.as_str().into())).unwrap();
    assert!(eventually(|| pages.replayed(two).is_some()), "range {two} is made new: {:?}", pages.failure(two));
    std::thread::sleep(TICK.saturating_mul(10));
    assert!(c.held(two, true), "and not dropped again");
    assert_eq!(told.now().len(), 1, "nothing more told: {:?}", told.now());
    pages.stop();
    drop(pages);

    let (again, heard) = (node_db(&c, &both, &two.to_string()), Told::default());
    let restarted = c.started(&again, &heard);
    assert_eq!(dropped_ranges(&again).unwrap(), Vec::<u64>::new(), "emptied as it starts");
    assert_eq!(heard.now(), [format!("drops emptied [{two}]")]);
    assert!(eventually(|| restarted.replayed(two).is_some()), "range {two} is kept: {:?}", restarted.failure(two));
    std::thread::sleep(TICK.saturating_mul(10));
    assert!(c.held(two, true) && c.stored(two), "range {two} made new is not dropped");
    assert_eq!(heard.now().len(), 1, "nothing more told: {:?}", heard.now());
    restarted.stop();
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D3603, D3981, D4090. A page node
/// keeping two ranges drops the second as CLUSTER.DROP_RANGES names it,
/// and once its group is gone from every log node and its pages from the
/// store it empties the setting and tells `drop_settings_emptied` naming
/// it. The directories the store kept for its pages are gone with them.
/// Named in CLUSTER.RANGES again, the range is made new and not dropped.
/// Started again with CLUSTER.DROP_RANGES naming it, as `--set` or its
/// configuration file gives it at each start, the node finds in its
/// record that the drop is done, empties the setting as it starts and
/// tells it, and keeps the range made new, neither refusing it as named
/// by both settings nor dropping it.
///
/// Regression test (R-TEST-7). The setting kept its value after the drop,
/// so a start dropped the range again, or refused a range made new since
/// under its number, and the store kept the range's directories, empty.
#[test]
fn a_drop_done_is_emptied_and_no_start_drops_again() {
    dropped_then_made_new("drops_done", false, 101);
}

/// Verifies: [EXTENSION] RULES.md D3760, D3981. As
/// `a_drop_done_is_emptied_and_no_start_drops_again`, in a cluster
/// CLOSED, the page node's certificate of role pages.
///
/// Regression test (R-TEST-7), as that test says.
#[test]
fn a_drop_done_is_emptied_and_no_start_drops_again_closed() {
    dropped_then_made_new("drops_done_closed", true, 111);
}

/// Range `range` dropped as `dropped` names it, the drop crashed with its
/// pages removed and its group held, and the node stopped.
fn crashed_dropping(c: &Cluster, (kept, range): (&str, u64), dropped: &str) {
    let (db, told) = (node_db(c, &format!("{kept},{range}"), ""), Told::default());
    let pages = c.started(&db, &told);
    assert!(eventually(|| pages.replayed(range).is_some()), "range {range} opened: {:?}", pages.failure(range));
    drop_cut::crash(range);
    db.set_setting(RANGES, &Value::Char(kept.into())).unwrap();
    db.set_setting(DROP_RANGES, &Value::Char(dropped.into())).unwrap();
    assert!(eventually(|| !drop_cut::crashing(range)), "the drop crashed");
    std::thread::sleep(TICK.saturating_mul(10));
    assert!(c.held(range, true) && !c.stored(range), "its pages removed and its group held");
    assert_eq!(dropped_ranges(&db).unwrap(), [range], "kept after a crash");
    assert_eq!(told.now(), Vec::<String>::new());
    pages.stop();
}

/// A page node's drop of range `first + 1` and then of `first + 2`
/// crashed, each then finished by a start, as the tests below say.
fn crashed_while_dropping(name: &str, closed: bool, first: u64) {
    let (one, two, three) = (first, first.saturating_add(1), first.saturating_add(2));
    let c = Cluster::new(name, closed);
    crashed_dropping(&c, (&one.to_string(), two), &two.to_string());
    let refused = drops_before(&node_db(&c, &format!("{one},{two}"), ""), &c.records()).unwrap_err();
    assert_eq!(refused.code, Code::Api, "range {two} named kept while its drop is not done");

    let (taken_out, heard) = (node_db(&c, &one.to_string(), ""), Told::default());
    let restarted = c.started(&taken_out, &heard);
    assert!(eventually(|| c.held(two, false)), "the drop is finished, though no setting names it");
    std::thread::sleep(TICK.saturating_mul(10));
    assert_eq!(heard.now(), Vec::<String>::new(), "no setting to empty");
    restarted.stop();
    drop(restarted);

    crashed_dropping(&c, (&one.to_string(), three), &three.to_string());
    let (given, again) = (node_db(&c, &one.to_string(), &three.to_string()), Told::default());
    let finished = c.started(&given, &again);
    assert!(drops_emptied(&given, &again, &[three]), "emptied: {:?}", again.now());
    assert!(c.held(three, false), "only once range {three} is dropped");
    assert!(finished.replayed(one).is_some() || eventually(|| finished.replayed(one).is_some()), "range {one} kept");
    finished.stop();
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D3603, D3981. A page node's drop of a
/// range crashes once its pages are removed and before its group is
/// dropped, and the node stops. CLUSTER.DROP_RANGES is not emptied and
/// nothing is told. A start naming the range kept is refused while its
/// drop is not done. Started again with the setting no longer naming it,
/// the node finishes the drop from its record, the group gone from every
/// log node, with nothing to empty. A second drop crashed alike, started
/// again with the setting still naming it, is finished, and only then is
/// the setting emptied and told.
///
/// Regression test (R-TEST-7). A drop cut short with its line taken out
/// left the range's group on the log nodes and its pages half removed.
#[test]
fn a_drop_cut_short_by_a_crash_is_finished_before_the_setting_is_emptied() {
    crashed_while_dropping("drops_crash", false, 121);
}

/// Verifies: [EXTENSION] RULES.md D3760, D3981. As
/// `a_drop_cut_short_by_a_crash_is_finished_before_the_setting_is_emptied`,
/// in a cluster CLOSED.
///
/// Regression test (R-TEST-7), as that test says.
#[test]
fn a_drop_cut_short_by_a_crash_is_finished_before_the_setting_is_emptied_closed() {
    crashed_while_dropping("drops_crash_closed", true, 131);
}
