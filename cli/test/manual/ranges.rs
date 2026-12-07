//! The examples of `turborel range` in the Operator's Guide's chapter of
//! the cluster, run as printed, on a cluster in one process of three log
//! nodes, a page node keeping ranges 1 and 2, and a compute node writing
//! each, each serving SQL over TLS to OPS, whose password is proved by
//! SCRAM-SHA-256.

use std::num::NonZeroU32;
use std::sync::Arc;

use turborel::db::{Database, SignIn, UserLimits};
use turborel::value::Value;
use turborel_cli::{Command, PASSWORD_VARIABLE};
use turborel_client::connection::Mechanism;
use turborel_client::ranges::{Proof, SCHEMA_DEFAULT, secured, through};
use turborel_client::scram::Scram;
use turborel_client::settings::{TlsFiles, TlsMode};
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

/// Range `range`'s compute node, its SQL served over TLS of `pki` to OPS,
/// the range's owner, by password in the range's database, and its claim's address that
/// server's.
fn compute(range: u64, (log_nodes, listen): (&str, &str), pki: &Pki, runtime: &tokio::runtime::Runtime) -> Compute {
    let (chain, key) = (pki.chain.display().to_string(), pki.key.display().to_string());
    let given = [
        (ROLE, COMPUTE),
        (LOG_NODES, log_nodes),
        (PAGE_NODES, listen),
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
    let done = turborel_cli::range::connect(&invocation.options, || Ok(String::new())).and_then(|connect| {
        let wait = turborel_cli::range::wait_of(&invocation.options);
        let ranges = turborel_cli::range::client(connect, &invocation.schema, (wait, invocation.batch_bytes))?;
        turborel_cli::range::run(&ranges, &invocation.command, &mut out)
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

/// Writes keys on both sides of `m` to range 1, through compute node 1 at
/// `port`, as clients would, over TLS trusting `pki`'s authority, OPS
/// proved by password.
fn written(port: u16, pki: &Pki) {
    let files = TlsFiles { roots: Some(pki.authority.clone()), ..TlsFiles::default() };
    let config = turborel_client::tls::modes::config(TlsMode::VerifyFull, &files).unwrap().unwrap();
    let proof: Proof = Arc::new(|| -> Box<dyn Mechanism> { Box::new(Scram::new(PASSWORD)) });
    let connect = through(vec![format!("localhost:{port}")], "OPS", (secured(config, None), proof));
    let wait = std::time::Duration::from_secs(30);
    let ranges =
        Arc::new(turborel_cli::range::client(connect, SCHEMA_DEFAULT, (wait, turborel_client::ranges::DEFAULT_BATCH_BYTES)).unwrap());
    let mut txn = ranges.begin();
    for key in ["a", "b", "x", "y"] {
        txn.put(key, "1");
    }
    txn.commit().unwrap();
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D3610, D3614, D3615, D3618. The
/// chapter's sessions of `turborel range` run as printed, over TLS that
/// verifies each node for its own host, OPS proved by password: range 1
/// given every key at compute node 1, and, once keys are written, split
/// into range 2 and merged back at compute node 2, which sends each
/// connection for range 1 on to compute node 1.
#[test]
fn the_range_examples_run_as_printed() {
    let scratch = Scratch::new("manual-ranges");
    let pki = pki("manual-ranges-pki");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let held = ports(4);
    let log_nodes: Vec<String> = held[..3].iter().enumerate().map(|(n, p)| format!("{}=127.0.0.1:{p}", n + 1)).collect();
    let log_nodes = log_nodes.join(",");
    let logs: Vec<Started> = (1..=3_u32)
        .map(|me| {
            let db = configured(&[(ROLE, LOG), (NODE, &me.to_string()), (LOG_NODES, &log_nodes)]);
            release(held[usize::try_from(me).unwrap() - 1]);
            started(db, Some(&scratch.path(&format!("log{me}"))), &runtime)
        })
        .collect();
    let listen = format!("127.0.0.1:{}", held[3]);
    let page_db = configured(&[(ROLE, PAGES), (LISTEN, &listen), (LOG_NODES, &log_nodes), (RANGES, "1,2")]);
    release(held[3]);
    let pages = started(page_db, Some(&scratch.path("pages")), &runtime);
    owned(&pages.db);
    assert!(eventually(|| table(&pages.db, SERVING) == ["2"]), "the page node opens ranges 1 and 2: {:?}", table(&pages.db, SERVING));
    let nodes: Vec<Compute> = (1..=2).map(|range| compute(range, (&log_nodes, &listen), &pki, &runtime)).collect();
    owned(&logs[0].db);
    assert!(eventually(|| table(&logs[0].db, SERVING) == ["2"]), "log node 1 knows both writers: {:?}", table(&logs[0].db, SERVING));
    let ports = [nodes[0].server.address.port(), nodes[1].server.address.port()];
    let sessions = sessions();
    assert_eq!(sessions.len(), 2, "the chapter shows two sessions of turborel range");
    run(&sessions[0], ports, &pki);
    written(ports[0], &pki);
    run(&sessions[1], ports, &pki);
    // Each node is stopped before the runtime its services run on.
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
