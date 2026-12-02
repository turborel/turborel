//! Members lost while parts run on them (RULES.md D1519). A member
//! stopped while a spread query reads leaves its rows whole. Members cut
//! off from the group and stopped and started again, while a writer moves
//! amounts between accounts and readers on a member kept running read
//! their sum spread over the others, never see a sum but the one the
//! writer keeps. A member gone silent with its connections open is given
//! up a view timeout after it was last heard, and reads go on whole. The
//! gate runs these twenty times over.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use turborel::db::Database;
use turborel::error::{Code, SqlError};

use super::group::Group;
use super::{PARTS, analyzed, caught_up, now, reader, shown, spread};
use crate::replication::eventually;

/// The accounts, and the amount each begins with.
const ACCOUNTS: usize = SUMMED * EVERY;
const AMOUNT: usize = 100;
/// One account in this many is summed, and amounts move only among them.
const EVERY: usize = 10;
/// The accounts summed.
const SUMMED: usize = 300;

/// The sum a reader reads, as one spread part over the accounts. It keeps
/// one row in `EVERY`, so its rows given back leave members room to gain
/// (RULES.md D1518).
const SUM: &str = "SELECT SUM(BAL), COUNT(*) FROM A WHERE MOD(ID, 10) = 0";

/// Makes the accounts on the primary of `group` and waits for every member
/// to hold them.
fn accounts(group: &Group) {
    group.on_primary(|db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            Group::user(db, "OWNER")?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        Group::begun(db)?;
        db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE A (ID INTEGER NOT NULL PRIMARY KEY, BAL INTEGER)").map_err(|e| e.code)?;
        let s = db.session("Y");
        for first in (0..ACCOUNTS).step_by(500) {
            let values: Vec<String> = (first..first + 500).map(|id| format!("({id}, {AMOUNT})")).collect();
            s.run(&format!("INSERT INTO A VALUES {}", values.join(", "))).map_err(|e| e.code)?;
        }
        s.commit().map_err(|e| e.code)
    });
    for node in &group.nodes {
        assert!(caught_up(&node.db, SUM, &kept()), "{:?}\n{:?}", now(&node.db, SUM), node.kept.all());
    }
}

/// The sum and count every snapshot holds.
fn kept() -> String {
    format!("{},{SUMMED}", SUMMED * AMOUNT)
}

/// What the writer and the test share. The writer stays off the member
/// `avoid` names, and counts its rounds, so the test lets a commit there end
/// before it cuts the member off or stops it. A commit a primary cut off
/// cannot end stays in doubt, held until its database is dropped, so the
/// database could not close (RULES.md D25).
#[derive(Default)]
struct Writing {
    done: AtomicBool,
    moved: AtomicUsize,
    rounds: AtomicUsize,
    avoid: std::sync::Mutex<Option<usize>>,
}

impl Writing {
    /// Keeps the writer off member `me`, or lets it back with None, once a
    /// round it may have begun there has ended.
    fn avoid(&self, me: Option<usize>) {
        *self.avoid.lock().unwrap() = me;
        let round = self.rounds.load(Ordering::SeqCst);
        let went = eventually(|| self.rounds.load(Ordering::SeqCst) > round + 1);
        assert!(went, "the writer goes round, avoiding {me:?}, from round {round} to {}", self.rounds.load(Ordering::SeqCst));
    }
}

/// Moves amounts between the accounts summed on whichever of `dbs` takes
/// changes, until `writing` is done, counting the moves committed. A member
/// that does not serve, or is stopped, refuses them, and the next is tried.
fn writer(dbs: Vec<Database>, writing: Arc<Writing>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut n = 0_usize;
        while !writing.done.load(Ordering::SeqCst) {
            n += 1;
            writing.rounds.fetch_add(1, Ordering::SeqCst);
            let (from, to) = (n * 7 % SUMMED * EVERY, n * 13 % SUMMED * EVERY);
            let avoided = *writing.avoid.lock().unwrap();
            for (_, db) in dbs.iter().enumerate().filter(|(at, _)| Some(*at) != avoided) {
                let s = db.session("Y");
                let committed = s.run(&format!("UPDATE A SET BAL = BAL - 3 WHERE ID = {from}")).is_ok()
                    && s.run(&format!("UPDATE A SET BAL = BAL + 3 WHERE ID = {to}")).is_ok()
                    && s.commit().is_ok();
                if committed {
                    writing.moved.fetch_add(1, Ordering::SeqCst);
                    break;
                }
                drop(s.rollback());
            }
        }
    })
}

/// The reads of the sum counted, and the last refused, which a test that
/// waits for reads in vain shows. Then the reads of the sum under EXPLAIN
/// ANALYZE counted, and whether one noted morsels placed on a member read
/// here, as a part given up on a member leaves them.
#[derive(Default)]
struct Reads {
    count: AtomicUsize,
    refused: std::sync::Mutex<Option<Code>>,
    analyses: AtomicUsize,
    reran: AtomicBool,
}

impl Reads {
    /// The reads counted.
    fn counted(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    /// The last read refused, if any was.
    fn refused(&self) -> Option<Code> {
        *self.refused.lock().unwrap()
    }
}

/// The sum `SUM` reads in `s`, or the whole error it fails with.
fn summed(s: &turborel::db::Session) -> Result<Vec<String>, SqlError> {
    let mut c = s.open_cursor(SUM)?;
    let mut out = Vec::new();
    while let Some(r) = c.fetch()? {
        out.push(r.iter().map(ToString::to_string).collect::<Vec<_>>().join(","));
    }
    Ok(out)
}

/// A session of Y on `db` reading in parts spread over two members, if
/// `db` takes one now. One being opened again refuses it.
fn reading(db: &Database) -> Option<turborel::db::Session> {
    let s = db.session("Y");
    for set in PARTS {
        s.run(set).ok()?;
    }
    s.run("SET EXECUTOR.SPREAD_MEMBERS = 2").ok()?;
    Some(s)
}

/// Reads the sum spread from `db` until `writing` is done, failing the test on any
/// sum but the one kept, and counts the reads in `read`. A read refused
/// as a view changes, or as the database is opened again, is not counted.
fn summer(db: Database, writing: Arc<Writing>, read: Arc<Reads>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut session = None;
        while !writing.done.load(Ordering::SeqCst) {
            let Some(s) = &session else {
                session = reading(&db);
                std::thread::sleep(Duration::from_millis(20));
                continue;
            };
            let got = summed(s);
            drop(s.rollback());
            // A view changing may refuse a read, never give another sum. A
            // database opened again from another member's state refuses its
            // sessions begun before, so the reader connects again. One begun
            // as it opens, as an embedding program's session is, which no
            // login refuses, may find its catalog not yet read, its table
            // not yet defined.
            if let Err(e @ SqlError { code: Code::TransactionState | Code::Connection | Code::SyntaxRule, .. }) = &got {
                *read.refused.lock().unwrap() = Some(e.code);
                if e.code != Code::TransactionState {
                    session = None;
                }
                continue;
            }
            assert_eq!(got.map_err(|e| format!("{e:?}")), Ok(vec![kept()]), "a spread read keeps the sum");
            read.count.fetch_add(1, Ordering::SeqCst);
        }
    })
}

/// Reads the sum spread from `db` under EXPLAIN ANALYZE until `writing` is
/// done, counting the reads in `read` and noting there each that shows
/// morsels placed on a member read here. A read refused is not counted,
/// and one refused as the database is opened again connects again.
fn analyst(db: Database, writing: Arc<Writing>, read: Arc<Reads>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut session = None;
        while !writing.done.load(Ordering::SeqCst) {
            let Some(s) = &session else {
                session = reading(&db);
                std::thread::sleep(Duration::from_millis(20));
                continue;
            };
            let got = shown(s, &format!("EXPLAIN ANALYZE {SUM}"));
            drop(s.rollback());
            match got {
                Ok(text) => {
                    if text.contains("rerun here=") {
                        read.reran.store(true, Ordering::SeqCst);
                    }
                    read.analyses.fetch_add(1, Ordering::SeqCst);
                }
                Err(Code::TransactionState) => {}
                Err(_) => session = None,
            }
        }
    })
}

/// Verifies: [EXTENSION] RULES.md D1519. Each of the other members stopped
/// in turn, and started again, while readers on the first read the sum of
/// the accounts spread over them and a writer moves amounts, every read
/// gives the sum kept and no error. Once both are back the reads spread
/// again.
#[test]
fn a_member_stopped_mid_part_leaves_its_rows_whole() {
    let mut group = Group::new("spread-stopped", 3);
    accounts(&group);
    let (writing, read) = (Arc::new(Writing::default()), Arc::new(Reads::default()));
    let dbs = group.nodes.iter().map(|n| n.db.clone()).collect();
    let threads = [
        writer(dbs, Arc::clone(&writing)),
        summer(group.nodes[0].db.clone(), Arc::clone(&writing), Arc::clone(&read)),
        summer(group.nodes[0].db.clone(), Arc::clone(&writing), Arc::clone(&read)),
    ];
    // Member 0 serves the first view, and only backups are stopped, so no
    // view need change. A backup started again asks the others before it
    // starts one (RULES.md D1620), so it deposes no primary it can hear.
    assert_eq!(group.primary(), 0, "member 0 serves the first view");
    let changed = |group: &Group| group.nodes[0].kept.of("Replica").iter().filter(|e| e.contains("ViewChanged")).count();
    let views = changed(&group);
    for me in [1, 2] {
        let before = read.counted();
        assert!(eventually(|| read.counted() > before + 3));
        writing.avoid(Some(me));
        group.stop(me);
        let after = read.counted();
        assert!(eventually(|| read.counted() > after + 3), "reads go on without member {me}, refused {:?}", read.refused());
        group.restart(me);
        writing.avoid(None);
    }
    writing.done.store(true, Ordering::SeqCst);
    for thread in threads {
        thread.join().unwrap();
    }
    assert!(writing.moved.load(Ordering::SeqCst) > 0, "the writer moved amounts");
    // A database opened again refuses every session begun before (RULES.md
    // D1413), so each look connects again, as the summers do.
    let db = &group.nodes[0].db;
    assert!(
        eventually(|| reading(db).is_some_and(|s| spread(&s, SUM))),
        "both members back, the part spreads again:\n{:?}",
        reading(db).map(|s| analyzed(&s, SUM))
    );
    assert_eq!(
        (group.primary(), changed(&group)),
        (0, views),
        "a backup started again deposed the primary: {:?}",
        group.nodes[0].kept.of("Replica")
    );
    group.stop_all();
}

/// Verifies: [EXTENSION] RULES.md D1512, D1515, D1519. Each other member
/// cut off from the group and joined again in turn, and stopped and
/// started again while cut off, while readers on the first read the sum spread and a
/// writer moves amounts. Every read gives the sum kept, as a member's part
/// lost to a cut is read here, and a member behind the reader's snapshot
/// as it joins again declines or waits. The rows read spread once the
/// group is whole again.
#[test]
fn members_cut_off_and_stopped_never_change_a_read() {
    let mut group = Group::new("spread-cut", 3);
    accounts(&group);
    let (writing, read) = (Arc::new(Writing::default()), Arc::new(Reads::default()));
    let dbs = group.nodes.iter().map(|n| n.db.clone()).collect();
    let threads = [
        writer(dbs, Arc::clone(&writing)),
        summer(group.nodes[0].db.clone(), Arc::clone(&writing), Arc::clone(&read)),
        summer(group.nodes[0].db.clone(), Arc::clone(&writing), Arc::clone(&read)),
    ];
    let reads = |group: &Group, at: &str| {
        let before = read.counted();
        assert!(eventually(|| read.counted() > before + 3), "{at}, refused {:?}: {:?}", read.refused(), group.nodes[0].kept.all());
    };
    for step in 0..4 {
        let me = 1 + step % 2;
        writing.avoid(Some(me));
        group.cut(me, true);
        reads(&group, &format!("step {step}, member {me} cut"));
        if step >= 2 {
            group.stop(me);
            reads(&group, &format!("step {step}, member {me} stopped"));
            group.restart(me);
        }
        group.cut(me, false);
        writing.avoid(None);
        std::thread::sleep(Duration::from_millis(100));
        reads(&group, &format!("step {step}, member {me} joined again"));
    }
    writing.done.store(true, Ordering::SeqCst);
    for thread in threads {
        thread.join().unwrap();
    }
    assert!(writing.moved.load(Ordering::SeqCst) > 0, "the writer moved amounts");
    let s = reader(&group.nodes[0].db, "Y", 2);
    assert!(eventually(|| spread(&s, SUM)), "the group whole again, the part spreads:\n{}", analyzed(&s, SUM));
    drop(s);
    group.stop_all();
}

/// Verifies: [EXTENSION] RULES.md D1515, D1519. Each other member silenced
/// in turn, what it sends over every connection open to the first held
/// while each stays open, as a half open connection is, while readers on
/// the first read the sum spread and a writer moves amounts. A part open on
/// the silent member is given up once nothing is heard from it for a view
/// timeout, and its morsels are read on the first. So every read gives the
/// sum kept and reads go on. Rounds go on until a read under EXPLAIN
/// ANALYZE while a member is silent notes morsels placed on a member read
/// here, as a part given up on the silent member leaves them. The rows
/// read spread once every member is heard again. Whether it passes never
/// turns on how long a read takes, as the waits only turn a hang into a
/// failure (R-TEST-5).
#[test]
fn a_member_gone_silent_with_its_links_open_leaves_reads_whole() {
    let group = Group::new("spread-silent", 3);
    accounts(&group);
    let (writing, read) = (Arc::new(Writing::default()), Arc::new(Reads::default()));
    let dbs = group.nodes.iter().map(|n| n.db.clone()).collect();
    let threads = [
        writer(dbs, Arc::clone(&writing)),
        summer(group.nodes[0].db.clone(), Arc::clone(&writing), Arc::clone(&read)),
        summer(group.nodes[0].db.clone(), Arc::clone(&writing), Arc::clone(&read)),
        analyst(group.nodes[0].db.clone(), Arc::clone(&writing), Arc::clone(&read)),
    ];
    let mut caught = false;
    for round in 0..40 {
        let me = 1 + round % 2;
        let before = read.counted();
        assert!(eventually(|| read.counted() > before + 3), "reads before member {me} is silenced, round {round}");
        writing.avoid(Some(me));
        read.reran.store(false, Ordering::SeqCst);
        group.silence(me, true);
        let (after, analyses) = (read.counted(), read.analyses.load(Ordering::SeqCst));
        let went = eventually(|| read.counted() > after + 3);
        assert!(went, "reads go on with member {me} silent, round {round}, refused {:?}", read.refused());
        let analyzed_silent = eventually(|| read.analyses.load(Ordering::SeqCst) > analyses + 1);
        assert!(analyzed_silent, "reads under EXPLAIN ANALYZE go on with member {me} silent, round {round}");
        caught = read.reran.load(Ordering::SeqCst);
        group.silence(me, false);
        writing.avoid(None);
        if caught {
            break;
        }
    }
    assert!(caught, "a read noted morsels of a part given up on a silent member read here");
    writing.done.store(true, Ordering::SeqCst);
    for thread in threads {
        thread.join().unwrap();
    }
    assert!(writing.moved.load(Ordering::SeqCst) > 0, "the writer moved amounts");
    let s = reader(&group.nodes[0].db, "Y", 2);
    assert!(eventually(|| spread(&s, SUM)), "every member heard again, the part spreads:\n{}", analyzed(&s, SUM));
    drop(s);
    group.stop_all();
}
