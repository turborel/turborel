//! A replica group whose process is starved of a processor, frozen and
//! thawed by turns as a tight processor quota does (RULES.md D1623,
//! D1624). The group runs in a process of its own, this test binary run
//! again for that test alone, which the test freezes and thaws. Each
//! freeze is longer than a view timeout and a lease. The group is healthy
//! but slow, so it keeps its view, and its primary serves every statement.

use std::env;
use std::fs::File;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use turborel_test_support::database::rows;

use crate::common::Scratch;
use crate::spread::group::Group;

/// The environment variable that has the group's test run.
const STARVED: &str = "TURBOREL_STARVED_GROUP";
/// The test that runs the group.
const ALONE: &str = "starved::the_group_runs_while_its_process_is_frozen_by_turns";
/// How long each freeze stands, past the group's view timeout of 10 ticks
/// of 50 ms and its lease of 5.
const FROZEN: Duration = Duration::from_millis(700);
/// How long the process runs between freezes. It runs three tenths of the
/// time.
const THAWED: Duration = Duration::from_millis(300);
/// How long the group works through the freezes once it is made.
const SPAN: Duration = Duration::from_secs(10);
/// The most the process may take, freezes and all.
const MOST: Duration = Duration::from_secs(240);

/// Sends `signal` to the process `pid`. One already ended is no matter.
fn signal(signal: &str, pid: u32) {
    drop(Command::new("kill").args([signal, &pid.to_string()]).stderr(Stdio::null()).status());
}

/// The group's process, thawed and ended however the test ends.
struct Starved(Child);

impl Drop for Starved {
    fn drop(&mut self) {
        signal("-CONT", self.0.id());
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

/// Verifies: [DESIGN] RULES.md D1623, D1624, D1417 [VRR §4.2]. A group of
/// three whose process is frozen for 700 ms and thawed for 300 ms by turns,
/// past its view timeout and its lease at every freeze, keeps its view and
/// serves every statement on its primary for ten seconds. Regression test
/// (R-TEST-7). On a loaded machine a healthy primary refused statements
/// as its lease lapsed, and a stall longer than a view timeout had every
/// backup give it up.
#[test]
fn a_group_frozen_by_turns_keeps_its_view_and_serves() {
    let scratch = Scratch::new("starved");
    let log = scratch.path("group.log");
    let me = env::current_exe().unwrap();
    let child = Command::new(&me)
        .args(["--exact", ALONE, "--test-threads=1", "--nocapture"])
        .env(STARVED, "1")
        .stdout(Stdio::null())
        .stderr(File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut starved = Starved(child);
    let (pid, began) = (starved.0.id(), Instant::now());
    let status = loop {
        if let Some(status) = starved.0.try_wait().unwrap() {
            break status;
        }
        assert!(began.elapsed() < MOST, "the group's process ran past {MOST:?}");
        thread::sleep(THAWED);
        signal("-STOP", pid);
        thread::sleep(FROZEN);
        signal("-CONT", pid);
    };
    let told = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(status.success(), "the group, frozen by turns, changed views or refused a statement:\n{}", told.trim());
}

/// Makes table Y.T on the primary of `group`, tried again as the group
/// changes views while it forms. Each failure is told, whole.
fn made(group: &Group) {
    let began = Instant::now();
    loop {
        let db = &group.nodes[group.primary()].db;
        let tried = (|| {
            if db.owner()?.is_none() {
                Group::user(db, "OWNER").unwrap_or(());
                db.set_owner("OWNER")?;
            }
            Group::begun(db).unwrap_or(());
            db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY)").map(drop)
        })();
        let Err(e) = tried else { return };
        eprintln!("the table not made: {e:?}");
        assert!(began.elapsed() < MOST / 4, "the table not made: {e:?}");
        thread::sleep(THAWED);
    }
}

/// The view changes each member of `group` reported.
fn changes(group: &Group) -> Vec<usize> {
    group.nodes.iter().map(|n| n.kept.of("Replica").iter().filter(|e| e.contains("ViewChanged")).count()).collect()
}

/// Verifies: [DESIGN] RULES.md D1623, D1624. Run by
/// `a_group_frozen_by_turns_keeps_its_view_and_serves` in a process it
/// freezes by turns, a group of three made, then working on its primary
/// for `SPAN`, changes no view and refuses no statement. Run without
/// `STARVED`, it runs nothing.
#[test]
fn the_group_runs_while_its_process_is_frozen_by_turns() {
    if env::var(STARVED).is_err() {
        return;
    }
    let group = Group::new("starved", 3);
    made(&group);
    let primary = group.primary();
    let before = changes(&group);
    let s = group.nodes[primary].db.session("Y");
    let (began, mut done) = (Instant::now(), 0_u32);
    while began.elapsed() < SPAN {
        done += 1;
        let worked = s
            .run(&format!("INSERT INTO T VALUES ({done})"))
            .and_then(|_| s.commit())
            .map_err(|e| format!("{e:?}"))
            .and_then(|()| rows(&s, "SELECT COUNT(*) FROM T").map_err(|code| format!("{code:?}")));
        let events: Vec<Vec<String>> = group.nodes.iter().map(|n| n.kept.of("Replica")).collect();
        assert!(worked.is_ok(), "statement {done} refused: {worked:?}; events {events:?}");
        assert_eq!(worked.unwrap(), [done.to_string()], "every row committed");
    }
    assert!(done >= 5, "the group did little work, {done} rows");
    assert_eq!(changes(&group), before, "no view change: {:?}", group.nodes.iter().map(|n| n.kept.of("Replica")).collect::<Vec<_>>());
    assert!(group.nodes[primary].serves(), "the primary serves on");
    s.rollback().unwrap();
    drop(s);
    group.stop_all();
}
