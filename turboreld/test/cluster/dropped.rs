//! A range a page node drops, named again, as an operator does it with
//! `SET DATABASE` and the node's configuration file (RULES.md D3603,
//! D3981, D4090). Three log nodes and a page node over a `dir:` store,
//! each a process, and a compute node of range 2 started in a new
//! directory each time its rows are read or written. Once the drop is
//! done the page node empties CLUSTER.DROP_RANGES, so the number is made
//! new when named again, and a start whose file still names the drop
//! empties it again and neither refuses nor drops the range made since.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Child;
use std::time::Duration;

use turborel_client::connection::{Connection, Trust};
use turborel_client::told::Offer;
use turborel_test_support::Scratch;
use turborel_test_support::client::rows;
use turborel_test_support::tls::{Pki, pki};

use super::{answered, eventually, line, spawn};

/// The page node's owner, whom `--owner` makes as it first starts.
const OWNER: &str = "OWNER";

/// What the page node shows of CLUSTER.DROP_RANGES, its value and where
/// it comes from.
const DROP_SETTING: &str = "SELECT COALESCE(TRIM(SETTING_VALUE), '') || '|' || TRIM(VALUE_SOURCE) FROM INFORMATION_SCHEMA.SETTINGS \
                            WHERE SETTING_NAME = 'CLUSTER.DROP_RANGES'";

/// CLUSTER.DROP_RANGES at its default, as SETTINGS shows it.
const EMPTIED: &str = "|DEFAULT";

/// What the page node writes to its log as it empties the setting of the
/// drop of range 2.
const EMPTIED_EVENT: &str = r#""event":"drop_settings_emptied","ranges":[2]"#;

/// Makes range 2's table, which a range made new does not hold yet.
const MADE: &str = "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)";

/// What the page node would say of a range named by both settings.
const NAMED_BOTH: &str = "named by CLUSTER.RANGES and CLUSTER.DROP_RANGES both";

/// The cluster's processes and where they keep their files.
struct Dropping {
    scratch: Scratch,
    pki: Pki,
    /// The log nodes' ports, then the page node's link port and its SQL
    /// port.
    logs: Vec<u16>,
    pages: (u16, u16),
    /// A port for each compute node started, the next first.
    compute: Vec<u16>,
    log_nodes: Vec<Child>,
    page_node: Option<Child>,
    /// How many compute nodes were started, each in a new directory.
    started: usize,
}

impl Dropping {
    /// Starts the log nodes, and the page node keeping range 1 as its file
    /// says.
    fn start() -> Dropping {
        let (scratch, pki) = (Scratch::new("turboreld-dropped"), pki("turboreld-dropped-pki"));
        let free = turborel_test_support::ports::ports(10);
        let (logs, pages, compute) = (free[..3].to_vec(), (free[3], free[4]), free[5..].to_vec());
        std::fs::write(scratch.path("password"), "secret\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(scratch.path("password"), std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let mut cluster = Dropping { scratch, pki, logs, pages, compute, log_nodes: Vec::new(), page_node: None, started: 0 };
        cluster.log_nodes = (1..=3).map(|n| spawn(&cluster.log_line(n))).collect();
        cluster.pages_from("[CLUSTER]\nRANGES = '1'\n");
        cluster
    }

    /// Log node `n`'s command line.
    fn log_line(&self, n: usize) -> Vec<String> {
        let port = self.logs[n - 1];
        turborel_test_support::ports::release(port);
        let more = [("CLUSTER.NODE", n.to_string()), ("CLUSTER.LISTEN", format!("127.0.0.1:{port}")), ("SERVER.PORT", "0".into())];
        line(&self.scratch, &self.pki, (&format!("log{n}"), "LOG"), (&self.logs, self.pages.0), &more)
    }

    /// Starts the page node, its configuration file written with `file`
    /// first. One running is killed first.
    fn pages_from(&mut self, file: &str) {
        if let Some(mut running) = self.page_node.take() {
            running.kill().unwrap();
            running.wait().unwrap();
        }
        let config = self.scratch.path("pages.toml");
        std::fs::write(&config, file).unwrap();
        let (listen, sql) = self.pages;
        turborel_test_support::ports::release(listen);
        turborel_test_support::ports::release(sql);
        let store = format!("dir:{}", self.scratch.path("store").display());
        let more = [("CLUSTER.LISTEN", format!("127.0.0.1:{listen}")), ("SERVER.PORT", sql.to_string()), ("CLUSTER.STORE", store)];
        let mut words = line(&self.scratch, &self.pki, ("pages", "PAGES"), (&self.logs, listen), &more);
        words.extend(["--config".to_owned(), config.display().to_string(), "--owner".to_owned(), OWNER.to_owned()]);
        words.extend(["--password-file".to_owned(), self.scratch.path("password").display().to_string()]);
        self.page_node = Some(spawn(&words));
    }

    /// A connection to the node whose SQL port is `port`, as `user`,
    /// offering `offer`, once it takes one. A compute node's range is its
    /// database, entered by naming the range (RULES.md D4122).
    fn connected(&self, port: u16, user: &str, offer: &Offer) -> Connection<std::net::TcpStream> {
        let mut last = None;
        let reached = eventually(|| {
            let stream = std::net::TcpStream::connect(("127.0.0.1", port)).ok().map(answered);
            last = stream.and_then(|stream| Connection::open_offering(stream, (user, &mut Trust), offer.clone()).ok());
            last.is_some()
        });
        assert!(reached, "the node at {port} takes a connection:\n{}", self.told());
        last.unwrap()
    }

    /// The rows of `sql` the page node's owner reads, none if it fails.
    fn pages_rows(&self, sql: &str) -> Vec<String> {
        let mut c = self.connected(self.pages.1, OWNER, &Offer::default());
        let read = c.query(sql).map(|o| rows(&o)).unwrap_or_default();
        drop(c.query("COMMIT WORK"));
        drop(c.terminate());
        read
    }

    /// Has the page node's owner run `set`, a `SET DATABASE`, and commit.
    fn pages_set(&self, set: &str) {
        let mut c = self.connected(self.pages.1, OWNER, &Offer::default());
        c.query(set).unwrap_or_else(|e| panic!("{set}: {e:?}\n{}", self.told()));
        c.query("COMMIT WORK").unwrap();
        drop(c.terminate());
    }

    /// Whether the page node comes to show its ranges, each SERVING, as
    /// `ranges` names them.
    fn serves(&self, ranges: &[u64]) -> bool {
        let want: Vec<String> = ranges.iter().map(|r| format!("{r},SERVING")).collect();
        eventually(|| self.pages_rows("SELECT RANGE_ID, TRIM(STATE) FROM INFORMATION_SCHEMA.CLUSTER_RANGES ORDER BY RANGE_ID") == want)
    }

    /// Whether any log node holds range 2's group.
    fn logged(&self) -> bool {
        (1..=3).any(|n| self.scratch.path(&format!("log{n}")).join("cluster").join("g2").exists())
    }

    /// Whether the store keeps anything of range 2, a file or a
    /// directory.
    fn stored(&self) -> bool {
        self.scratch.path("store").join("turborel").join("range2").exists()
    }

    /// How many times the page node told CLUSTER.DROP_RANGES emptied of
    /// the drop of range 2, across its starts.
    fn emptied(&self) -> usize {
        std::fs::read_to_string(self.scratch.path("pages.log")).unwrap_or_default().matches(EMPTIED_EVENT).count()
    }

    /// Whether the page node ever said a range was named by both settings,
    /// in its log or as it failed to start.
    fn named_both(&self) -> bool {
        let said = |file: &&str| std::fs::read_to_string(self.scratch.path(file)).unwrap_or_default().contains(NAMED_BOTH);
        ["pages.log", "pages.log.err"].iter().any(said)
    }

    /// Whether, within a while, the page node has dropped range 2 whole,
    /// its group gone from every log node and its pages and directories
    /// from the store, and emptied the setting, the `times`th time told.
    fn dropped(&self, times: usize) -> bool {
        eventually(|| !self.logged() && !self.stored() && self.emptied() == times && self.pages_rows(DROP_SETTING) == [EMPTIED])
    }

    /// Starts a compute node of range 2 in a new directory, runs each of
    /// `sql` there as X, each committed, and kills it. It gives the rows
    /// of the last.
    fn on_range_two(&mut self, sql: &[&str]) -> Vec<String> {
        let (name, port) = (format!("compute{}", self.started), self.compute[self.started]);
        self.started += 1;
        turborel_test_support::ports::release(port);
        let more = [("CLUSTER.RANGES", "2".into()), ("CLUSTER.ADDRESS", format!("localhost:{port}")), ("SERVER.PORT", port.to_string())];
        let mut node = spawn(&line(&self.scratch, &self.pki, (&name, "COMPUTE"), (&self.logs, self.pages.0), &more));
        let mut c = self.connected(port, "X", &Offer::default().range(2));
        let mut last = Vec::new();
        for statement in sql {
            let outcome = c.query(statement).unwrap_or_else(|e| panic!("{statement}: {e:?}\n{}", self.told()));
            last = if statement.starts_with("SELECT") { rows(&outcome) } else { Vec::new() };
            c.query("COMMIT WORK").unwrap();
        }
        drop(c.terminate());
        node.kill().unwrap();
        node.wait().unwrap();
        last
    }

    /// Every node's diagnostics, for a test that fails.
    fn told(&self) -> String {
        let dir = std::fs::read_dir(self.scratch.path("")).unwrap();
        let told = |p: &Path| p.extension().is_some_and(|x| x == "log" || x == "err");
        let mut out = String::new();
        for path in dir.filter_map(Result::ok).map(|e| e.path()).filter(|p| told(p)) {
            writeln!(out, "{}:\n{}", path.display(), std::fs::read_to_string(&path).unwrap_or_default()).unwrap();
        }
        out
    }
}

impl Drop for Dropping {
    fn drop(&mut self) {
        for child in self.log_nodes.iter_mut().chain(self.page_node.as_mut()) {
            // A node that ended already has nothing to kill.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Verifies: [EXTENSION] RULES.md D3603, D3981, D4090. Three log nodes and
/// a page node over a `dir:` store, each a process. The page node's owner
/// sets CLUSTER.RANGES to '1,2' by `SET DATABASE`, and both serve. Range 2
/// is written, then taken out of CLUSTER.RANGES and named in
/// CLUSTER.DROP_RANGES. Its group goes from every log node, its pages and
/// directories from the store, and SETTINGS shows CLUSTER.DROP_RANGES at
/// its default, the drop told by `drop_settings_emptied`. Named again,
/// range 2 is made new and serves, holding none of its old rows.
///
/// The page node is then started again with a configuration file naming
/// ranges 1 and 2 kept and range 2 dropped. The start empties the setting,
/// tells it, and keeps the range made new with its rows. Dropped again by
/// SQL and started with a file naming range 1 kept and range 2 dropped, as
/// the file of an operator who wrote the drop there, the start empties the
/// setting again, and range 2 named by `SET DATABASE` is made new. No range
/// is ever refused as named by both settings.
///
/// Regression test (R-TEST-7). The page node kept the number in
/// CLUSTER.DROP_RANGES after the drop, so naming the range again was
/// refused, SQLCODE -910, as named by both settings, and a `dir:` store
/// kept the range's directories, empty.
#[test]
fn a_range_dropped_is_made_new_when_named_again() {
    let mut cluster = Dropping::start();
    assert!(cluster.serves(&[1]), "range 1 serves:\n{}", cluster.told());
    cluster.pages_set("SET DATABASE CLUSTER.RANGES = '1,2'");
    assert!(cluster.serves(&[1, 2]), "both serve:\n{}", cluster.told());
    let written = cluster.on_range_two(&[MADE, "INSERT INTO T VALUES (1)", "SELECT K FROM T"]);
    assert_eq!(written, ["1"]);

    cluster.pages_set("SET DATABASE CLUSTER.RANGES = '1'");
    cluster.pages_set("SET DATABASE CLUSTER.DROP_RANGES = '2'");
    assert!(cluster.dropped(1), "range 2 dropped whole and the setting emptied:\n{}", cluster.told());
    assert!(cluster.serves(&[1]), "range 1 alone");
    cluster.pages_set("SET DATABASE CLUSTER.RANGES = '1,2'");
    assert!(cluster.serves(&[1, 2]), "range 2 made new:\n{}", cluster.told());
    let made_new = cluster.on_range_two(&[MADE, "SELECT COUNT(*) FROM T"]);
    assert_eq!(made_new, ["0"], "none of its old rows");
    cluster.on_range_two(&["INSERT INTO T VALUES (7)"]);

    cluster.pages_from("[CLUSTER]\nRANGES = '1,2'\nDROP_RANGES = '2'\n");
    assert!(eventually(|| cluster.emptied() == 2), "the start empties the file's drop and tells it:\n{}", cluster.told());
    assert_eq!(cluster.pages_rows(DROP_SETTING), [EMPTIED]);
    assert!(cluster.serves(&[1, 2]), "range 2 made new is kept:\n{}", cluster.told());
    assert_eq!(cluster.on_range_two(&["SELECT K FROM T"]), ["7"], "with its rows");

    cluster.pages_set("SET DATABASE CLUSTER.RANGES = '1'");
    cluster.pages_set("SET DATABASE CLUSTER.DROP_RANGES = '2'");
    assert!(cluster.dropped(3), "dropped again:\n{}", cluster.told());
    cluster.pages_from("[CLUSTER]\nRANGES = '1'\nDROP_RANGES = '2'\n");
    assert!(eventually(|| cluster.emptied() == 4), "emptied as it starts:\n{}", cluster.told());
    assert_eq!(cluster.pages_rows(DROP_SETTING), [EMPTIED]);
    assert!(cluster.serves(&[1]), "range 1 alone:\n{}", cluster.told());
    cluster.pages_set("SET DATABASE CLUSTER.RANGES = '1,2'");
    assert!(cluster.serves(&[1, 2]), "range 2 made new:\n{}", cluster.told());
    assert_eq!(cluster.on_range_two(&[MADE, "SELECT COUNT(*) FROM T"]), ["0"], "none of the rows before");
    std::thread::sleep(Duration::from_secs(1));
    assert!(!cluster.named_both(), "no range refused as named by both settings:\n{}", cluster.told());
    assert_eq!(cluster.emptied(), 4, "nothing more emptied");
}
