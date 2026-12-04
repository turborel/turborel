//! \[TOOL\] A list-append workload on a group of real databases in the
//! simulator (RULES.md D57, D1429). The primary's database takes
//! transactions at SERIALIZABLE, each reading the lists of some keys and
//! appending its own number to others, one at a time, a commit waiting on
//! the group as moments pass. Each transaction's reads and appends are
//! kept, with its outcome: committed, rolled back before its commit was
//! asked or told rolled back by its commit, or unknown, its commit having
//! failed otherwise (RULES.md D3401). The plan's faults fill the
//! disks of a minority of the members a while, as the faults of the issue
//! that brought it did, each such replica started again in place. Others
//! partition and crash the group, and hand its primacy over. At the
//! end every member must serve again, holding what the primary holds, and
//! the lists the history leaves must be serializable (`history.rs`).

mod history;

use std::collections::BTreeMap;

use turborel::db::Database;
use turborel::error::Code;

use super::super::super::group::Make;
use super::super::{PER_MILLE, Plan, Rng, Violation, serving_primary};
use super::{DatabaseReport, Replicas};
use crate::database::rows;
use history::{Op, Outcome, Txn};

/// The class of SQLSTATE of a transaction rolled back [ISO/IEC 9075-2:2023
/// §24.1].
const ROLLED_BACK: &str = "40";

/// The outcome of a commit that answered `committed`. One told rolled
/// back, SQLSTATE class 40, is held to it, so a commit the group took
/// though its client heard it rolled back is a violation (RULES.md D3401).
/// Any other failure, in doubt or a connection lost, may have committed.
fn ended(committed: turborel::error::Result<()>) -> Outcome {
    let Err(e) = committed else { return Outcome::Committed };
    if e.sqlstate().class() == ROLLED_BACK { Outcome::Aborted } else { Outcome::Unknown }
}

/// The keys whose lists are appended to.
const KEYS: u64 = 5;
/// The schema the primary's database defines first.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE L (K INTEGER NOT NULL UNIQUE, V VARCHAR(30000))";
/// The most reads and appends a transaction makes, each of another key,
/// so fewer than `KEYS`.
const MOST_OPS: u64 = 4;

/// What a run of list appends did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppendsReport {
    /// What the databases did, compared at the end.
    pub databases: DatabaseReport,
    /// Transactions committed.
    pub committed: u64,
    /// Transactions rolled back before their commit was asked, or told
    /// rolled back by it.
    pub aborted: u64,
    /// Transactions whose commit failed otherwise, committed or not.
    pub unknown: u64,
}

/// A run: the group, the transactions' history, and the next number.
struct Appends {
    replicas: Replicas,
    rng: Rng,
    history: Vec<Txn>,
    next: u64,
}

/// Runs `plan` from `seed` with real databases taking list appends, each
/// replica made by `make`. Then every member must serve again, holding
/// what the primary holds, and the history must be serializable.
///
/// # Errors
///
/// The first violation found, naming the seed.
pub fn simulate_appends(seed: u64, plan: &Plan, make: &Make) -> Result<AppendsReport, Violation> {
    let replicas = Replicas::new(seed, plan, make)?;
    let mut run = Appends { replicas, rng: Rng::new(seed.rotate_left(17)), history: Vec::new(), next: 1 };
    while !run.replicas.runner.world().over() {
        run.replicas.moments(1)?;
        let now = run.replicas.runner.world().now();
        if run.replicas.runner.plan.appending(now) && run.rng.chance(run.replicas.runner.plan.append) {
            run.transact()?;
        }
        if !run.replicas.runner.world().calm() && run.rng.chance(run.replicas.runner.plan.faults.hand_over) {
            run.replicas.hand_over()?;
        }
    }
    run.checked()
}

impl Appends {
    /// A transaction of the primary's database, if one serves; the list
    /// table made first.
    fn transact(&mut self) -> Result<(), Violation> {
        let Some((index, _)) = serving_primary(&self.replicas.runner) else { return Ok(()) };
        let Some(db) = self.replicas.database(index) else { return Ok(()) };
        if made(&db) {
            let txn = self.run_one(&db);
            self.history.push(txn);
        }
        self.replicas.runner.world().check()
    }

    /// One transaction on `db`, as the history keeps it: each of its reads
    /// and appends of another key, from one at random on.
    fn run_one(&mut self, db: &Database) -> Txn {
        let id = self.next;
        self.next += 1;
        let s = db.session("APP");
        let mut ops = Vec::new();
        let mut going = s.run("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").is_ok();
        let first = self.rng.below(KEYS);
        for op in 0..self.rng.between(1, MOST_OPS) {
            let key = (first + op) % KEYS;
            if !going {
                break;
            }
            if self.rng.chance(PER_MILLE / 2) {
                match rows(&s, &format!("SELECT V FROM L WHERE K = {key}")) {
                    Ok(found) => ops.push(Op::Read(key, list(&found))),
                    Err(_) => going = false,
                }
            } else {
                going = s.run(&format!("UPDATE L SET V = V || ',{id}' WHERE K = {key}")).is_ok();
                if going {
                    ops.push(Op::Append(key, id));
                }
            }
        }
        let outcome = if going {
            ended(s.commit())
        } else {
            // Rolled back before its commit was asked, so nothing of it
            // committed, whatever the rollback answers.
            let _ = s.rollback();
            Outcome::Aborted
        };
        Txn { id, ops, outcome }
    }

    /// The end: the databases compared (`Replicas::compare`), every member
    /// serving again, taking logins with its driver unfailed, and the lists
    /// the primary holds serializable with the history.
    fn checked(&mut self) -> Result<AppendsReport, Violation> {
        for index in (0..self.replicas.replicas()).filter(|&i| self.replicas.runner.world().joined(i)) {
            let driver = self.replicas.runner.driver(index);
            let failed = driver.as_ref().map(|d| d.failed());
            let login = self.replicas.database(index).map(|db| serves(&db));
            if !matches!((&failed, &login), (Some(None), Some(Ok(())))) {
                let standing = driver.map_or_else(|| "down".to_owned(), |d| d.describe());
                let why = format!("replica {} does not serve again: failed {failed:?}, login {login:?}; {standing}", index + 1);
                return Err(self.replicas.runner.world().fail(&why));
            }
        }
        let databases = self.replicas.compare()?;
        let primary = self.replicas.primary().ok_or_else(|| self.replicas.runner.world().fail("no primary at the end"))?;
        let db = self.replicas.database(primary).ok_or_else(|| self.replicas.runner.world().fail("the primary's database is gone"))?;
        let finals = finals(&db).map_err(|code| self.replicas.runner.world().fail(&format!("the lists are not read: {code:?}")))?;
        history::check(&self.history, &finals).map_err(|why| self.replicas.runner.world().fail(&why))?;
        let count = |outcome: Outcome| u64::try_from(self.history.iter().filter(|t| t.outcome == outcome).count()).unwrap();
        Ok(AppendsReport {
            databases,
            committed: count(Outcome::Committed),
            aborted: count(Outcome::Aborted),
            unknown: count(Outcome::Unknown),
        })
    }
}

/// Whether `db` holds the list table with every key, made if not: the
/// schema defined, or the keys missing inserted, both committed.
fn made(db: &Database) -> bool {
    let s = db.session("APP");
    let Ok(count) = rows(&s, "SELECT COUNT(*) FROM L") else {
        let _ = db.schema(SCHEMA);
        return false;
    };
    if count == [KEYS.to_string()] {
        return true;
    }
    for key in 0..KEYS {
        let _ = s.run(&format!("INSERT INTO L VALUES ({key}, '')"));
    }
    let _ = s.commit();
    false
}

/// Whether `db` serves: it takes a login, and a session of it reads the
/// catalog, or why not.
fn serves(db: &Database) -> Result<(), String> {
    db.login_service().map_err(|e| e.to_string())?;
    let s = db.session("APP");
    let mut cursor = s.open_cursor("SELECT COUNT(*) FROM INFORMATION_SCHEMA.TABLES").map_err(|e| e.to_string())?;
    cursor.fetch().map(|_| ()).map_err(|e| e.to_string())
}

/// The list a read found: the numbers its text holds, in order.
fn list(found: &[String]) -> Vec<u64> {
    found.iter().flat_map(|text| text.split(',').filter(|n| !n.is_empty()).filter_map(|n| n.parse().ok())).collect()
}

/// Every key's list, as `db` holds it.
fn finals(db: &Database) -> Result<BTreeMap<u64, Vec<u64>>, Code> {
    let s = db.session("APP");
    let mut lists = BTreeMap::new();
    for key in 0..KEYS {
        lists.insert(key, list(&rows(&s, &format!("SELECT V FROM L WHERE K = {key}"))?));
    }
    Ok(lists)
}
