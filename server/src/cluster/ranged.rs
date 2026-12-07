//! \[EXTENSION\] A compute node or a follower of several ranges, each kept
//! apart as the databases a server serves together are (RULES.md D4120 to
//! D4128).
//!
//! The node's own database is the server's default. It holds the node's
//! settings, CLUSTER.RANGES among them, and its own users, and shows the
//! ranges the node writes or serves (`ranged/shown.rs`). Each range
//! CLUSTER.RANGES names is a database of its own, made by the program
//! (`RangeMaker`) and given the node's own settings (`given`). It is
//! opened by a writer or a follower of its own, claimed, fenced and
//! dropped on its own (`cluster/compute.rs`, `cluster/follower.rs`), and
//! then served beside the default by the name `RANGE_` and its number
//! (`databases.rs`, RULES.md D1551). So its users, catalog, memory budget,
//! workers and processor time are its own, and its share of the process's
//! memory limit is a database's (RULES.md D2965).
//!
//! A range whose writer stops, fenced by another or dropped, stops its
//! database's node, which fails that database alone (RULES.md D229,
//! D1551). The node's watch then lets it go, and takes it again only once
//! CLUSTER.RANGES has stopped naming it and names it anew, so a node never
//! claims back a range another writer fenced it from (RULES.md D4123).
//! The watch takes CLUSTER.RANGES within a tick of a change, as SET
//! DATABASE or SIGHUP gives it (`ranged/watch.rs`, RULES.md D4124).
//!
//! A session naming no range and no database enters the node's default
//! range, and one naming the database NODE the node's own
//! (`ranged/homed.rs`, RULES.md D4260, D4261).

mod homed;
mod shown;
mod watch;

pub use homed::{NODE_DATABASE, default_fits, default_range};

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::runtime::Handle;
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError};
use turborel::settings::Source;

use super::compute::linked::Links;
use super::compute::{ComputeNode, Writer};
use super::follower::FollowerNode;
use super::links::links;
use super::{Role, compute_config, follow_config, ranged_fits, ranges, role, tick};
use crate::auth::Authenticator;
use crate::databases::{Databases, Opened};
use crate::replication::Hub;
use crate::settings;

/// \[EXTENSION\] What begins the name of a range's database, served beside
/// the node's own (RULES.md D4122).
pub const RANGE_DATABASE: &str = "RANGE_";

/// \[EXTENSION\] The name range `range`'s database is served by.
pub fn range_database(range: u64) -> String {
    format!("{RANGE_DATABASE}{range}")
}

/// \[EXTENSION\] What tells whether a range's node writes its log, true
/// once it does, false once it never will, none while it may yet, and the
/// time between its looks (RULES.md D4070).
pub type Writing = (Box<dyn Fn() -> Option<bool> + Send + Sync>, Duration);

/// \[EXTENSION\] What makes the database of each range a node of several
/// writes or serves, the program's (RULES.md D4121).
///
/// The contract (RULES.md R-SAFE-3) is this. `made` returns a database not
/// yet opened, sharing no state with any other the server serves, with
/// every plug-in and sink of its own set, the server's settings declared,
/// and the node's own settings `home` holds given it as `given` gives
/// them. `authenticators` gives those its clients prove who they are by,
/// over its own users, once it is open. `served` is told once it is
/// served, and begins the work the program does on it once its node
/// writes, as making its owner. `closed` is told once it is let go, its
/// database closed after. None calls back into the node.
pub trait RangeMaker: Send + Sync {
    /// The database of range `range`, made ready to open.
    ///
    /// # Errors
    ///
    /// Why it could not be made.
    fn made(&self, range: u64, home: &Database) -> Result<Database>;
    /// The authenticators of `db`, range `range`'s database opened.
    ///
    /// # Errors
    ///
    /// Why one could not be made.
    fn authenticators(&self, range: u64, db: &Database) -> Result<Vec<Arc<dyn Authenticator>>>;
    /// Told that range `range`'s database `db` is served, and whether its
    /// node writes. By default nothing is done.
    fn served(&self, _range: u64, _db: &Database, _writing: Writing) {}
    /// Told that range `range`'s database `db` is let go. By default
    /// nothing is done.
    fn closed(&self, _range: u64, _db: &Database) {}
}

/// \[EXTENSION\] What gives the authenticators of a range's database, over
/// its own users.
pub type Authenticators = Arc<dyn Fn(&Database) -> Result<Vec<Arc<dyn Authenticator>>> + Send + Sync>;

/// \[EXTENSION\] The maker of a program that registers nothing with a
/// range's database. It declares the server's settings, gives the
/// node's, and gives the authenticators it is given, none by default, as a
/// program whose clients are its own sessions needs.
#[derive(Default)]
pub struct Plain {
    authenticators: Option<Authenticators>,
}

impl Plain {
    /// \[EXTENSION\] The maker whose ranges' clients prove who they are by
    /// what `authenticators` gives each range's database.
    pub fn authenticating(authenticators: Authenticators) -> Plain {
        Plain { authenticators: Some(authenticators) }
    }
}

impl RangeMaker for Plain {
    fn made(&self, _range: u64, home: &Database) -> Result<Database> {
        let db = Database::new();
        settings::declare_replication(&db)?;
        settings::declare(&db)?;
        given(home, &db)?;
        Ok(db)
    }

    fn authenticators(&self, _range: u64, db: &Database) -> Result<Vec<Arc<dyn Authenticator>>> {
        self.authenticators.as_ref().map_or_else(|| Ok(Vec::new()), |made| made(db))
    }
}

/// \[EXTENSION\] Gives `db`, a range's database, the node's own settings
/// `home` holds now (RULES.md D4125). Each of the node's is set as the
/// node's, as each node's own are kept nowhere (RULES.md D3320), and one
/// `home` no longer sets is given its default again. Where and how the
/// server takes connections, its TLS files among them, is the node's
/// (D4103), so the member TLS reads the node's certificate in each range
/// and nothing of the node's is written into the range's log. A node's
/// setting `home` holds a default of the program's for, as the files `tls
/// init` wrote give (D4105), is given that default, kept nowhere. A value
/// `db` holds already is left, so the watch gives them every tick, and a
/// node's setting set later, as the program's start or SIGHUP sets it,
/// reaches each range within a tick. A setting `db` does not declare is
/// passed by.
///
/// # Errors
///
/// As a value is refused.
pub fn given(home: &Database, db: &Database) -> Result<()> {
    let held = db.settings()?;
    for listed in home.settings()? {
        let name = &listed.definition.name;
        let Some(own) = held.iter().find(|h| h.definition.name == *name) else { continue };
        match (listed.source, own.source) {
            (Source::Node, Source::Node | Source::Default | Source::Database | Source::Session) => {
                if own.source != Source::Node || !same(&own.value, &listed.value) {
                    db.set_setting(name, &listed.value)?;
                }
            }
            (Source::Default, Source::Node) => db.reset_setting(name)?,
            (Source::Default, Source::Default) => {
                if listed.definition.node && !same(&own.value, &listed.value) {
                    db.set_setting_default(name, &listed.value)?;
                }
            }
            (Source::Default, Source::Database | Source::Session)
            | (Source::Session, Source::Default | Source::Database | Source::Session | Source::Node)
            | (Source::Database, Source::Default | Source::Node | Source::Database | Source::Session) => {}
        }
    }
    Ok(())
}

/// Whether `a` and `b` are the same value of a setting, as each is shown.
fn same(a: &turborel::value::Value, b: &turborel::value::Value) -> bool {
    a.to_string() == b.to_string()
}

/// \[EXTENSION\] What writes or serves one range of a node of several.
pub enum RangeNode {
    /// Its writer.
    Compute(ComputeNode),
    /// Its follower.
    Follower(FollowerNode),
}

impl RangeNode {
    /// Stops it, as its own stop does.
    fn stop(&self) {
        match self {
            RangeNode::Compute(node) => node.stop(),
            RangeNode::Follower(node) => node.stop(),
        }
    }

    /// What it writes as, a writer's or a follower's once it took its
    /// range.
    fn writer(&self) -> Option<&Arc<Writer>> {
        match self {
            RangeNode::Compute(node) => Some(node.writer()),
            RangeNode::Follower(node) => node.taken(),
        }
    }

    /// What tells whether it writes, a writer at once, looked at every
    /// `tick`.
    fn writing(&self, tick: Duration) -> Writing {
        match self {
            RangeNode::Compute(_) => (Box::new(|| Some(true)), tick),
            RangeNode::Follower(node) => (Box::new(node.writing()), node.tick()),
        }
    }
}

/// \[EXTENSION\] What opens a range's database, not yet opened, as the
/// writer or follower of the range, as the node's settings say or as a
/// test gives it.
pub type Opens = Arc<dyn Fn(&Database, u64) -> Result<RangeNode> + Send + Sync>;

/// A range's database and what writes or serves it.
pub(super) struct Held {
    pub(super) db: Database,
    pub(super) node: RangeNode,
}

/// What a node of several ranges shares with its watch and its views.
pub(super) struct Ranged {
    /// The node's own database, the server's default.
    home: Database,
    maker: Arc<dyn RangeMaker>,
    opens: Opens,
    /// The ranges it writes or serves, by number.
    held: Mutex<BTreeMap<u64, Held>>,
    /// The ranges whose node stopped, kept out until CLUSTER.RANGES no
    /// longer names them, and shown as they stopped.
    stopped: Mutex<BTreeMap<u64, Held>>,
    /// The server's databases, once it serves.
    databases: OnceLock<Databases>,
    /// The hub a follower's ranges' parts are taken at, if it takes them,
    /// or a compute node's ranges' range links, if it takes them. Either
    /// takes the range links of each range it writes (RULES.md D3788).
    hub: Arc<OnceLock<Arc<Hub>>>,
    /// Held while the ranges are brought to the setting, so a call and the
    /// watch never open one range twice.
    reconciling: Mutex<()>,
    tick: Duration,
}

/// \[EXTENSION\] A compute node or a follower of the ranges CLUSTER.RANGES
/// names, started.
pub struct RangesNode {
    ranged: Arc<Ranged>,
    stopping: Arc<AtomicBool>,
    watch: Mutex<Option<JoinHandle<()>>>,
}

/// An error of a node of several ranges.
pub(super) fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D4120: {why}"))
}

impl RangesNode {
    /// \[EXTENSION\] Opens each range `home`'s CLUSTER.RANGES names as its
    /// role says, each database made by `maker`, the node's links run on
    /// `runtime`. A follower taking parts takes them at one hub of the
    /// node's (RULES.md D4127), and a compute node taking range links
    /// takes those of each range at one hub too (RULES.md D3788).
    ///
    /// # Errors
    ///
    /// As the settings are wrong, the hub fails to listen, or a range
    /// fails to open, those opened before then let go.
    pub fn start(home: &Database, maker: Arc<dyn RangeMaker>, runtime: &Handle) -> Result<RangesNode> {
        let hub = Arc::new(OnceLock::new());
        let opens = opens(home, runtime, Arc::clone(&hub));
        let follow = follow_config(home);
        // A compute node listens for range links before any range claims,
        // so a link asked as soon as a claim is seen finds it.
        if let (Role::Compute, Some(listen)) = (role(home), &follow.listen) {
            let _first = hub.set(Links::hub(home, (listen, tick(home)), runtime)?);
        }
        let node = RangesNode::over_at(home, maker, opens, Arc::clone(&hub)).inspect_err(|_| {
            if let Some(hub) = hub.get() {
                hub.stop();
            }
        })?;
        if let (Role::Follower, Some(listen)) = (role(home), &follow.listen) {
            let parts = shown::parts_hub(home, (listen, node.ranged.tick), &node.ranged, runtime)?;
            // Set once, as the node is made.
            let _first = node.ranged.hub.set(parts);
        }
        node.opened_all()?;
        Ok(node)
    }

    /// \[EXTENSION\] A node of `home`'s settings whose ranges `opens`
    /// opens, as a test gives it, each database made by `maker`, none
    /// opened yet. Its views are registered with `home`.
    ///
    /// # Errors
    ///
    /// As the views cannot be registered.
    pub fn over(home: &Database, maker: Arc<dyn RangeMaker>, opens: Opens) -> Result<RangesNode> {
        RangesNode::over_at(home, maker, opens, Arc::default())
    }

    /// A node as `over` makes, its hub, if it has one, `hub`.
    fn over_at(home: &Database, maker: Arc<dyn RangeMaker>, opens: Opens, hub: Arc<OnceLock<Arc<Hub>>>) -> Result<RangesNode> {
        let ranged = Arc::new(Ranged {
            home: home.clone(),
            maker,
            opens,
            held: Mutex::default(),
            stopped: Mutex::default(),
            databases: OnceLock::new(),
            hub,
            reconciling: Mutex::new(()),
            tick: tick(home),
        });
        super::shown::register(home, &ranged, false)?;
        Ok(RangesNode { ranged, stopping: Arc::new(AtomicBool::new(false)), watch: Mutex::new(None) })
    }

    /// \[EXTENSION\] Opens each range CLUSTER.RANGES names now, as the node
    /// starts. One that fails lets every one opened go.
    ///
    /// # Errors
    ///
    /// As the setting is wrong or a range fails to open.
    pub fn opened_all(&self) -> Result<()> {
        for range in ranges(&self.ranged.home)? {
            if let Err(e) = self.ranged.open(range) {
                self.stop();
                return Err(e);
            }
        }
        Ok(())
    }

    /// \[EXTENSION\] Serves each range's database beside the default
    /// through `databases`, has a Hello naming none enter the default
    /// range's (RULES.md D4260), and watches CLUSTER.RANGES from then on,
    /// every tick, on a thread of its own (RULES.md D4124). A second call
    /// serves nothing more.
    ///
    /// # Errors
    ///
    /// As a range's database cannot be served, or the thread made.
    pub fn serve(&self, databases: &Databases) -> Result<()> {
        if self.ranged.databases.set(databases.clone()).is_err() {
            return Ok(());
        }
        databases.set_entering(homed::entering(&self.ranged));
        for range in self.ranges() {
            self.ranged.serve_range(range)?;
        }
        let (ranged, stopping) = (Arc::clone(&self.ranged), Arc::clone(&self.stopping));
        // Through the thread manager's builder, labeled and given its stack
        // (RULES.md D55, R-SAFE-5).
        let watch = turborel::threads::builder("turborel-ranges".to_owned())
            .spawn(move || ranged.watch(&stopping))
            .map_err(|e| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D4124: no thread for the watch: {e}")))?;
        *self.watch.lock().unwrap_or_else(PoisonError::into_inner) = Some(watch);
        Ok(())
    }

    /// \[EXTENSION\] Brings the ranges to what CLUSTER.RANGES says now, as
    /// its watch does each tick (`ranged/watch.rs`).
    pub fn reconcile(&self) {
        self.ranged.reconcile();
    }

    /// \[EXTENSION\] The ranges it writes or serves now, in order.
    pub fn ranges(&self) -> Vec<u64> {
        self.ranged.held.lock().unwrap_or_else(PoisonError::into_inner).keys().copied().collect()
    }

    /// \[EXTENSION\] The database of range `range`, if it writes or serves
    /// it now.
    pub fn database(&self, range: u64) -> Option<Database> {
        self.ranged.held.lock().unwrap_or_else(PoisonError::into_inner).get(&range).map(|held| held.db.clone())
    }

    /// \[EXTENSION\] Runs `look` on what writes or serves range `range`,
    /// if it does now, as a test steps a stepped node.
    pub fn with_node<T>(&self, range: u64, look: impl FnOnce(&RangeNode) -> T) -> Option<T> {
        self.ranged.held.lock().unwrap_or_else(PoisonError::into_inner).get(&range).map(|held| look(&held.node))
    }

    /// \[EXTENSION\] Stops its watch, then lets every range go, each served
    /// no more and its database closed, and stops the hub.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(watch) = self.watch.lock().unwrap_or_else(PoisonError::into_inner).take() {
            // A watch that panicked has nothing more to stop.
            let _ended = watch.join();
        }
        for range in self.ranges() {
            self.ranged.let_go(range);
        }
        if let Some(hub) = self.ranged.hub.get() {
            hub.stop();
        }
    }
}

/// What opens each range's database as `home`'s settings say, by its
/// writer or follower over links secured as the node's own (`links.rs`), a
/// writer spreading its parts over its followers on `runtime`. Each takes
/// its range links at `hub`, the node's, once it is set and the range is
/// written (RULES.md D3788).
fn opens(home: &Database, runtime: &Handle, hub: Arc<OnceLock<Arc<Hub>>>) -> Opens {
    let (home, runtime) = (home.clone(), runtime.clone());
    Arc::new(move |db: &Database, range: u64| {
        let config = compute_config(&home, range)?;
        let nodes = links(&home, &config)?;
        match role(&home) {
            Role::Follower => {
                let follow = follow_config(&home);
                let node = FollowerNode::hubless(db, &config, (&follow, Some(&runtime)), nodes)?;
                if let Some(hub) = hub.get() {
                    node.takes_links_at(hub);
                }
                Ok(RangeNode::Follower(node))
            }
            Role::Compute | Role::None | Role::Log | Role::Pages => {
                let links = hub.get().map(|hub| Links::on_hub(db, &config, Arc::clone(hub), &runtime)).transpose()?;
                let node = ComputeNode::start_over(db, &config, nodes).inspect_err(|_| links.iter().for_each(Links::stop))?;
                node.linked(links);
                node.spread(&runtime).inspect_err(|_| node.stop())?;
                Ok(RangeNode::Compute(node))
            }
        }
    })
}

impl Ranged {
    /// Makes and opens range `range`'s database, once the node's own
    /// certificate binds it (RULES.md D4126). One that fails is let go.
    fn open(&self, range: u64) -> Result<()> {
        ranged_fits(&self.home, &[range])?;
        let db = self.maker.made(range, &self.home)?;
        match (self.opens)(&db, range) {
            Ok(node) => {
                self.held.lock().unwrap_or_else(PoisonError::into_inner).insert(range, Held { db, node });
                Ok(())
            }
            Err(e) => {
                self.maker.closed(range, &db);
                closed(&db);
                Err(e)
            }
        }
    }

    /// Serves range `range`'s database beside the default, if the server
    /// serves, and tells the maker.
    fn serve_range(&self, range: u64) -> Result<()> {
        let Some(databases) = self.databases.get() else { return Ok(()) };
        let found = {
            let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            held.get(&range).map(|held| (held.db.clone(), held.node.writing(self.tick)))
        };
        let Some((db, writing)) = found else { return Err(refused(&format!("the node holds no range {range}"))) };
        let authenticators = self.maker.authenticators(range, &db)?;
        databases.serve(&range_database(range), Opened { database: db.clone(), authenticators })?;
        self.maker.served(range, &db, writing);
        Ok(())
    }

    /// Lets range `range` go, served no more, its connections ended, its
    /// node stopped and its database closed. Its claim stays in force until
    /// another writer claims the range.
    fn let_go(&self, range: u64) {
        if let Some(databases) = self.databases.get() {
            // One not served, as one the server closed as it stopped, has
            // nothing more to close.
            let _closed = databases.close(&range_database(range));
        }
        let gone = self.held.lock().unwrap_or_else(PoisonError::into_inner).remove(&range);
        if let Some(gone) = gone {
            gone.node.stop();
            self.maker.closed(range, &gone.db);
            closed(&gone.db);
        }
    }
}

/// Closes `db`, a range's database. Its writes are the log service's, so
/// no checkpoint is needed, and one that fails to close has nothing more
/// to give up.
fn closed(db: &Database) {
    let _closed = db.close_without_checkpoint();
}
