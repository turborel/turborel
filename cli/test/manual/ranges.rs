//! The examples of `turborel range` in the Operator's Guide's chapter of
//! the cluster, run as printed, on a cluster in one process of three log
//! nodes, a page node keeping ranges 1 and 2, and a compute node writing
//! each, linked to the other, each serving SQL over TLS to OPS, whose
//! password is proved by SCRAM-SHA-256.

use std::num::NonZeroU32;
use std::sync::Arc;

use turborel::db::{Database, SignIn, UserLimits};
use turborel::value::Value;
use turborel_cli::{Command, Dialer, PASSWORD_VARIABLE};
use turborel_client::agent::Agent;
use turborel_client::ranges::{RangeError, Ranges, SCHEMA_DEFAULT};
use turborel_server::auth::Authenticator;
use turborel_server::cluster::ranged::Plain;
use turborel_server::password::Pbkdf2;
use turborel_server::scram::Scram as Verifying;
use turborel_server::settings::cluster::{ADDRESS, COMPUTE, LISTEN, LOG, LOG_NODES, NODE, PAGE_NODES, PAGES, RANGES, ROLE};
use turborel_server::settings::{TLS, TLS_CERTIFICATE, TLS_KEY};
use turborel_test_support::ports::{ports, release};
use turborel_test_support::server::{Running, start_with};
use turborel_test_support::tls::{Pki, pki};

use super::Example;
use super::cluster::{Started, configured, eventually, owned, started, started_making, table};
use crate::common::Scratch;

/// The chapter.
const PAGE: &str = "operator/14-cluster.md";
/// OPS's password, as TURBOREL_PASSWORD gives it.
const PASSWORD: &str = "ops's";
/// How many ranges a node's view shows serving.
const SERVING: &str = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.CLUSTER_RANGES WHERE STATE = 'SERVING'";

/// A compute node, its SQL server, and the port it serves at.
struct Compute {
    started: Started,
    server: Running,
}

/// Range `range`'s compute node, taking range links at `link`, its SQL
/// served over TLS of `pki` to OPS, the range's owner, by password in the
/// range's database, and its claim's address that server's.
fn compute(range: u64, (log_nodes, listen, link): (&str, &str, &str), pki: &Pki, runtime: &tokio::runtime::Runtime) -> Compute {
    let (chain, key) = (pki.chain.display().to_string(), pki.key.display().to_string());
    let given = [
        (ROLE, COMPUTE),
        (LOG_NODES, log_nodes),
        (PAGE_NODES, listen),
        (LISTEN, link),
        (TLS, "ON"),
        (TLS_CERTIFICATE, chain.as_str()),
        (TLS_KEY, key.as_str()),
    ];
    let db = configured(&given);
    let range_text = range.to_string();
    db.set_setting(RANGES, &Value::Char(range_text.as_str().into())).unwrap();
    let made = || Pbkdf2::new(NonZeroU32::new(10_000).unwrap());
    let server = start_with(&db, &[], scram(&db));
    db.set_setting(ADDRESS, &Value::Char(format!("localhost:{}", server.address.port()).into())).unwrap();
    let maker = Plain::authenticating(Arc::new(|db: &Database| Ok(scram(db))));
    let started = started_making(db, None, (runtime, Arc::new(maker)));
    started.node.serve(&server.databases).unwrap();
    let verifier = made().make(PASSWORD).unwrap().into_bytes();
    let db = started.range(range);
    db.create_user_signing_in("OPS", (&verifier, SignIn::Password), UserLimits::default()).unwrap();
    db.set_owner("OPS").unwrap();
    Compute { started, server }
}

/// The SCRAM authenticators of `db`, over its own users.
fn scram(db: &Database) -> Vec<Arc<dyn Authenticator>> {
    let scram = Verifying::new(db.clone(), &Pbkdf2::new(NonZeroU32::new(10_000).unwrap())).unwrap();
    vec![Arc::new(scram.plus()), Arc::new(scram)]
}

/// The shell sessions of the chapter's section of `turborel range`.
fn sessions() -> Vec<String> {
    let text = super::text_of(PAGE);
    let (_, from) = text.split_once("\n## Splitting and merging ranges\n").unwrap();
    let within = from.split("\n## ").next().unwrap_or_default();
    super::examples_in(within)
        .into_iter()
        .filter_map(|example| if let Example::Shell(session) = example { Some(session) } else { None })
        .collect()
}

/// What `turborel` shows run with `typed`, a command line of the chapter,
/// its compute node N reached at `ports[N - 1]` and its `ca.pem` the
/// authority of `pki`, the password from the environment.
fn ran(typed: &str, ports: [u16; 2], pki: &Pki) -> String {
    let mut words: Vec<String> =
        typed.strip_prefix("$ turborel ").unwrap_or_else(|| panic!("not run: {typed}")).split_whitespace().map(str::to_owned).collect();
    let after = |words: &[String], option: &str| words.iter().position(|w| w == option).map(|at| at + 1).unwrap();
    let (host, port, tls) = (after(&words, "-h"), after(&words, "-p"), after(&words, "--tls"));
    let node: usize = words[host].strip_prefix("compute").unwrap().parse().unwrap();
    "localhost".clone_into(&mut words[host]);
    words[port] = ports[node - 1].to_string();
    assert_eq!(words[tls], "ca.pem");
    words[tls] = pki.authority.display().to_string();
    let env = |name: &str| (name == PASSWORD_VARIABLE).then(|| PASSWORD.to_owned());
    let Ok(Command::Range(invocation)) = turborel_cli::parse(&words, &env) else { panic!("{typed}") };
    let mut out = Vec::new();
    let done = turborel_cli::connect(&invocation.options, || Ok(String::new())).and_then(|connection| {
        let dialer = Dialer::new(invocation.options.clone(), Box::new(|| Ok(String::new())));
        let mut agent = Agent::connected(dialer, connection);
        let done = turborel_cli::range::run(&mut agent, &invocation.command, &mut out);
        drop(agent.terminate());
        done
    });
    let mut shown = String::from_utf8(out).unwrap();
    if let Err(e) = done {
        shown.extend(format!("turborel range: {e}\n").chars());
    }
    shown
}

/// Runs `session`, each command line as `ran` runs it, its output the
/// lines printed after it.
fn run(session: &str, ports: [u16; 2], pki: &Pki) {
    let mut lines = session.lines().peekable();
    while let Some(typed) = lines.next() {
        let printed: String = std::iter::from_fn(|| lines.next_if(|l| !l.starts_with("$ "))).flat_map(|l| [l, "\n"]).collect();
        assert_eq!(ran(typed, ports, pki), printed, "{typed}");
    }
}

/// The rows of APP.T the database of range `range` at `node` holds
/// itself, read with its ranges let go a moment.
fn held(node: &Compute, range: u64) -> Vec<String> {
    held_of(node, range, ("APP", "SELECT COUNT(*) FROM T"))
}

/// What `sql`, a count, finds in the rows the database of range `range`
/// at `node` holds itself, as `user`, read with its ranges let go a
/// moment.
fn held_of(node: &Compute, range: u64, (user, sql): (&str, &str)) -> Vec<String> {
    let db = &node.started.range(range);
    let ranger = db.ranger();
    db.set_ranger(None).unwrap();
    let count = turborel_test_support::database::rows(&db.session(user), sql);
    db.set_ranger(ranger).unwrap();
    count.unwrap_or_default()
}

/// A ranges client whose connections reach compute node 1 at `port` over
/// TLS of `pki`'s authority, OPS proved by the password from the
/// environment, as `turborel range` reaches it.
fn client(port: u16, pki: &Pki) -> Ranges {
    let authority = pki.authority.display().to_string();
    let words = ["range", "-h", "localhost", "-p", &port.to_string(), "-U", "ops", "--tls", &authority, "bound", "1"];
    let words: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
    let env = |name: &str| (name == PASSWORD_VARIABLE).then(|| PASSWORD.to_owned());
    let Ok(Command::Range(invocation)) = turborel_cli::parse(&words, &env) else { panic!("{words:?}") };
    let options = invocation.options;
    Ranges::new(Arc::new(move || Ok(turborel_cli::connect(&options, || Ok(String::new())).unwrap())), SCHEMA_DEFAULT)
}

/// `step` run again while it fails as a conflict, as the client is told
/// to run one again, until it succeeds.
fn again(what: &str, step: impl Fn() -> Result<(), RangeError>) {
    let last = std::cell::RefCell::new(None);
    let done = || {
        let outcome = step();
        let conflict = matches!(outcome, Err(RangeError::Conflict(_)));
        *last.borrow_mut() = outcome.err();
        !conflict
    };
    assert!(eventually(done) && last.borrow().is_none(), "{what}: {:?}", last.borrow());
}

/// Makes RANGES.KV by `ranges` and moves the boundary of range 1 to its
/// key `n` by the client's call, the keys between going with it.
fn client_moves(ranges: &Ranges) {
    ranges.prepare().unwrap();
    again("the move", || ranges.move_boundary(1, "n"));
}

/// Writes keys `a`, `n` and `z` by `ranges` once range 1 holds every key
/// again, and reads one back where it lies, on range 1 at `node`.
fn client_writes(ranges: &Arc<Ranges>, node: &Compute) {
    again("the writes", || {
        let mut txn = ranges.begin();
        for key in ["a", "n", "z"] {
            txn.put(key, "1");
        }
        txn.commit()
    });
    assert_eq!(held_of(node, 1, ("OPS", "SELECT COUNT(*) FROM RANGES.KV")), ["3"], "every key at range 1");
    let mut txn = ranges.begin();
    assert_eq!(txn.get("z").unwrap().as_deref(), Some("1"), "read where it lies");
    txn.commit().unwrap();
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D3610, D3614, D3615, D3618, D3792,
/// D3793. The chapter's sessions of `turborel range` run as printed, over
/// TLS that verifies each node for its own host, OPS proved by password:
/// range 1, holding 200 rows of APP.T, given every key and split at key
/// 100 into range 2 at compute node 1, and the boundary moved to 50 and
/// range 2 merged back at compute node 2, which reaches range 1 over its
/// range link. The rows go with the keys, half to range 2 and back. In
/// between the ranges client, reaching compute node 1 as the command
/// does, makes RANGES.KV and moves the boundary of range 1 by ALTER RANGE
/// (D3792), and once range 1 holds every key again it writes three keys
/// there and reads one back.
#[test]
fn the_range_examples_run_as_printed() {
    let scratch = Scratch::new("manual-ranges");
    let pki = pki("manual-ranges-pki");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let held_ports = ports(6);
    let log_nodes: Vec<String> = held_ports[..3].iter().enumerate().map(|(n, p)| format!("{}=127.0.0.1:{p}", n + 1)).collect();
    let log_nodes = log_nodes.join(",");
    let logs: Vec<Started> = (1..=3_u32)
        .map(|me| {
            let db = configured(&[(ROLE, LOG), (NODE, &me.to_string()), (LOG_NODES, &log_nodes)]);
            release(held_ports[usize::try_from(me).unwrap() - 1]);
            started(db, Some(&scratch.path(&format!("log{me}"))), &runtime)
        })
        .collect();
    let listen = format!("127.0.0.1:{}", held_ports[3]);
    let page_db = configured(&[(ROLE, PAGES), (LISTEN, &listen), (LOG_NODES, &log_nodes), (RANGES, "1,2")]);
    release(held_ports[3]);
    let pages = started(page_db, Some(&scratch.path("pages")), &runtime);
    owned(&pages.db);
    assert!(eventually(|| table(&pages.db, SERVING) == ["2"]), "the page node opens ranges 1 and 2: {:?}", table(&pages.db, SERVING));
    let nodes: Vec<Compute> = (1..=2_u64)
        .map(|range| {
            let at = held_ports[usize::try_from(range).unwrap() + 3];
            release(at);
            compute(range, (&log_nodes, &listen, &format!("127.0.0.1:{at}")), &pki, &runtime)
        })
        .collect();
    owned(&logs[0].db);
    assert!(eventually(|| table(&logs[0].db, SERVING) == ["2"]), "log node 1 knows both writers: {:?}", table(&logs[0].db, SERVING));
    let one = &nodes[0].started.range(1);
    one.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    let values: Vec<String> = (0..200).map(|k| format!("({k})")).collect();
    let s = one.session("APP");
    s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
    let ports = [nodes[0].server.address.port(), nodes[1].server.address.port()];
    let sessions = sessions();
    assert_eq!(sessions.len(), 2, "the chapter shows two sessions of turborel range");
    run(&sessions[0], ports, &pki);
    assert_eq!((held(&nodes[0], 1), held(&nodes[1], 2)), (vec!["100".to_owned()], vec!["100".to_owned()]), "split at 100");
    let ranges = Arc::new(client(ports[0], &pki));
    client_moves(&ranges);
    run(&sessions[1], ports, &pki);
    assert_eq!((held(&nodes[0], 1), held(&nodes[1], 2)), (vec!["200".to_owned()], vec!["0".to_owned()]), "merged back");
    client_writes(&ranges, &nodes[0]);
    // Each node is stopped before the runtime its services run on.
    stopped(nodes, pages, logs);
}

/// Stops `nodes`, then `pages` and `logs`.
fn stopped(nodes: Vec<Compute>, pages: Started, logs: Vec<Started>) {
    for node in nodes {
        node.server.stop();
        node.started.node.stop(&node.started.db).unwrap();
        drop(node.started.db.close());
    }
    for each in [pages].into_iter().chain(logs) {
        each.node.stop(&each.db).unwrap();
        drop(each.db.close());
    }
}
