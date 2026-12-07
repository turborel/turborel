//! The server's settings, listed with the database's, those of where and
//! how it takes connections the node's own.

/// Verifies: [DESIGN] RULES.md D36, D42, D4103. The server's settings are
/// listed with the database's. Where it listens takes effect as it
/// starts, and is the node's, and its limits for each statement, the
/// database's. A value out of range is
/// refused (SQLCODE -910). A database served again keeps them declared
/// once. Its built-in protocol is named "native". SERVER.WORKERS is
/// `WORKERS_PER_PROCESSOR` for each processor the process may run on, at
/// most `MAX_WORKERS`. RULES.md D2520. As the count changes, here
/// simulated, its default follows once a setting changes or the server's
/// databases count again, and a value set stands over it. SERVER.LOGIN_EVENTS
/// is among them (RULES.md D3571).
#[test]
fn the_servers_settings_are_the_databases() {
    use turborel::settings::Effect;
    use turborel_server::server::Server;
    use turborel_server::settings::{HOST, MAX_WORKERS, PORT, WORKERS, WORKERS_PER_PROCESSOR};
    let db = turborel::db::Database::new();
    drop(Server::new(db.clone()).unwrap());
    drop(Server::new(db.clone()).unwrap());
    let listed = db.settings().unwrap();
    let effect = |name: &str| listed.iter().find(|l| l.definition.name == name).map(|l| l.definition.effect);
    assert_eq!((effect(HOST), effect(PORT), effect(WORKERS)), (Some(Effect::Start), Some(Effect::Start), Some(Effect::Statement)));
    let node = |name: &str| listed.iter().find(|l| l.definition.name == name).map(|l| l.definition.node);
    assert_eq!((node(HOST), node(PORT), node(WORKERS)), (Some(true), Some(true), Some(false)));
    assert_eq!(listed.iter().filter(|l| l.definition.name.starts_with("SERVER.")).count(), 31);
    assert_eq!(db.setting(PORT).unwrap().to_string(), "7422");
    let workers = db.processors().unwrap().saturating_mul(WORKERS_PER_PROCESSOR).min(MAX_WORKERS);
    assert_eq!(db.setting(WORKERS).unwrap().to_string(), workers.to_string());
    let number = |n: i128| turborel::value::Value::Exact(turborel::value::Decimal::new(n, 0));
    db.simulate_processors(Some(3)).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &number(0)).unwrap();
    assert_eq!(db.setting(WORKERS).unwrap().to_string(), "12", "on a setting changed");
    db.simulate_processors(Some(300)).unwrap();
    let server = Server::new(db.clone()).unwrap();
    server.databases().reread_processors();
    assert_eq!(db.setting(WORKERS).unwrap().to_string(), MAX_WORKERS.to_string(), "at most MAX_WORKERS");
    db.set_setting(WORKERS, &number(5)).unwrap();
    db.simulate_processors(Some(2)).unwrap();
    server.databases().reread_processors();
    assert_eq!(db.setting(WORKERS).unwrap().to_string(), "5", "a value set stands");
    db.simulate_processors(None).unwrap();
    assert_eq!(turborel_server::server::Protocol::name(&turborel_server::native::Native), "native");
    let refused = db.set_setting(WORKERS, &turborel::value::Value::Exact(turborel::value::Decimal::new(0, 0))).unwrap_err();
    assert_eq!(refused.code, turborel::error::Code::Api);
}

/// Verifies: [DESIGN] RULES.md D28, D36. A database a server serves waits
/// for a lock or a row another transaction holds, LOCKS.WAIT ON by
/// default, where one no server serves refuses at once. A value set
/// stands, and one set to its default is the server's again.
#[test]
fn a_served_database_waits_for_locks_by_default() {
    use turborel::value::Value;
    use turborel_server::server::Server;
    let shown = |db: &turborel::db::Database| db.setting("LOCKS.WAIT").unwrap().to_string();
    let db = turborel::db::Database::new();
    assert_eq!(shown(&db), "OFF");
    let server = Server::new(db.clone()).unwrap();
    assert_eq!(shown(&db), "ON");
    db.set_setting("LOCKS.WAIT", &Value::Char("OFF".into())).unwrap();
    assert_eq!(shown(&db), "OFF", "a value set stands");
    db.reset_setting("LOCKS.WAIT").unwrap();
    assert_eq!(shown(&db), "ON", "its default the server's");
    drop(server);
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §5.1, §6.2]; [DESIGN] RULES.md
/// D36, D42, D43. The owner, connected, configures the running server in
/// SQL. SET DATABASE of a server's limit takes effect at once, and a
/// connection past it is refused (SQLSTATE 08004). TO DEFAULT lifts it
/// again. Another user may not (SQLCODE -104).
#[test]
fn the_owner_configures_a_running_server() {
    use turborel_client::connection::{self, Trust};
    use turborel_server::settings::MAX_CONNECTIONS;

    use crate::common::{done, start, state};
    let db = turborel::db::Database::new();
    db.create_user("ANN", b"").unwrap();
    db.set_owner("ANN").unwrap();
    let server = start(&db, &[]);
    let mut ann = server.connect("ann");
    let mut bob = server.connect("bob");
    assert_eq!(state(&bob.query("SET DATABASE SERVER.MAX_CONNECTIONS = 1").unwrap_err()), ("42000", -104));
    assert_eq!(done(&ann.query("SET DATABASE SERVER.MAX_CONNECTIONS = 2").unwrap()), 0);
    assert_eq!(db.setting(MAX_CONNECTIONS).unwrap().to_string(), "2");
    let refused = connection::connect(server.address, "carol", &mut Trust).err().unwrap();
    assert_eq!(state(&refused).0, "08004", "two open: no third");
    assert_eq!(done(&ann.query("SET DATABASE SERVER.MAX_CONNECTIONS TO DEFAULT").unwrap()), 0);
    connection::connect(server.address, "carol", &mut Trust).unwrap().terminate().unwrap();
    bob.terminate().unwrap();
}

/// Verifies: [DESIGN] RULES.md D36, D42. A setting the server reads as it
/// starts shows the value it started with, and, once set apart from it,
/// that it waits for a restart. One read at once shows neither. The
/// longest message is read as each connection is taken. Regression test
/// (R-TEST-7). The value set showed as if in effect, and the longest
/// message as taken for each statement.
#[test]
fn a_setting_read_as_the_server_starts_says_a_change_waits() {
    use crate::common::{rows, start};
    use turborel_server::settings::{MAX_MESSAGE_BYTES, PORT, WORKERS};
    let db = turborel::db::Database::new();
    // SERVER.PORT is the owner's to see (RULES.md D3520).
    db.create_user("ANN", b"x").unwrap();
    db.set_owner("ANN").unwrap();
    let server = start(&db, &[]);
    let mut c = server.connect("ann");
    let shown = |c: &mut turborel_client::connection::Connection<std::net::TcpStream>, name: &str| {
        let sql = format!(
            "SELECT TRIM(SETTING_VALUE) || ',' || COALESCE(TRIM(STARTED_VALUE), 'NULL') || ',' || IS_PENDING || ',' || TRIM(TAKES_EFFECT) \
             FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = '{name}'"
        );
        rows(&c.query(&sql).unwrap())
    };
    assert_eq!(shown(&mut c, PORT), ["0,0,NO,START"]);
    db.set_setting(PORT, &turborel::value::Value::Exact(turborel::value::Decimal::new(7000, 0))).unwrap();
    assert_eq!(shown(&mut c, PORT), ["7000,0,YES,START"], "waits for a restart");
    assert_eq!(shown(&mut c, WORKERS).first().map(|r| r.ends_with(",NULL,NO,STATEMENT")), Some(true));
    assert_eq!(shown(&mut c, MAX_MESSAGE_BYTES), ["16777216,NULL,NO,CONNECTION"]);
    c.terminate().unwrap();
}

/// The words Appendix C gives `effect` in.
fn effect_words(effect: turborel::settings::Effect) -> &'static str {
    use turborel::settings::Effect;
    match effect {
        Effect::Statement => "at once",
        Effect::Transaction => "from the next transaction",
        Effect::Connection => "from the next connection",
        Effect::Start => "at the next start",
        Effect::Creation => "when the database is made",
    }
}

/// The sentence a switch of the optimizer's rule `name` declares, if
/// `name` is one, the rule's name in lower case.
fn rule_sentence(name: &str) -> Option<String> {
    let rule = name.strip_prefix("OPTIMIZER.")?.to_lowercase();
    Some(format!("Whether the optimizer's rule {rule} rewrites plans, ON, or not, OFF, as to compare plans made without it."))
}

/// Appendix C's sentence of the switches of the optimizer's rules, the
/// first `first` and the last `last`, said once for all.
fn rules_sentence(first: &str, last: &str) -> String {
    format!(
        "\nEach setting from {first} to {last} named OPTIMIZER and a rule's name switches that rule of the \
         optimizer, named in lower case. ON lets it rewrite plans, and OFF stops it, as to compare plans made \
         without it.\n"
    )
}

/// Appendix C's table and sentences of `listed`, as the page prints them.
/// The default of SERVER.WORKERS, four for each processor, is in words.
/// The switches of the optimizer's rules share one sentence.
fn appendix_section(listed: &[&turborel::settings::Listed]) -> String {
    use std::fmt::Write as _;
    let mut table = String::from("| Setting | Default | Values | Takes effect | |\n|---|---|---|---|---|\n");
    let mut sentences = String::new();
    let mut rules: Vec<&str> = Vec::new();
    for l in listed {
        let d = &l.definition;
        let mut default = d.default.to_string();
        if d.name == turborel_server::settings::WORKERS {
            "four per processor".clone_into(&mut default);
        }
        if default.is_empty() {
            "(empty)".clone_into(&mut default);
        }
        let scope = if d.per_session {
            "*session*"
        } else if d.node {
            "*node*"
        } else {
            ""
        };
        writeln!(table, "| {} | {default} | {} | {} | {scope} |", d.name, d.kind.described(), effect_words(d.effect)).unwrap();
        if rule_sentence(&d.name).is_some_and(|r| r == d.doc) {
            rules.push(&d.name);
        } else {
            writeln!(sentences, "- {}. {}", d.name, d.doc).unwrap();
        }
    }
    if let (Some(first), Some(last)) = (rules.first(), rules.last()) {
        sentences.push_str(&rules_sentence(first, last));
    }
    format!("{table}\nEach is described in a sentence.\n\n{sentences}")
}

/// Verifies: [TOOL] R-DOC-8; [DESIGN] RULES.md D36. Appendix C lists every
/// setting the database and its server declare, in the order of their
/// names, the database's then the server's, each with its default, the
/// values it takes, when a change takes effect, whether a session sets
/// it, and its sentence, as INFORMATION_SCHEMA.SETTINGS has them. The
/// server's, CLUSTER's among them (RULES.md D3104), are those of its default, SERVER.DATABASES among them
/// (RULES.md D1551). A setting a database declares alone is the
/// database's, whatever its name, as CLUSTER.BATCH_BYTES and
/// CLUSTER.BATCH_CHANGES are (RULES.md D3775). It lists no setting that is
/// not declared.
#[test]
fn appendix_c_lists_every_setting_as_declared() {
    let db = turborel::db::Database::new();
    turborel_server::settings::declare(&db).unwrap();
    turborel_server::databases::declare(&db).unwrap();
    let mut listed = db.settings().unwrap();
    listed.sort_by(|a, b| a.definition.name.cmp(&b.definition.name));
    // The database's are those a database declares alone, the batches of
    // a transaction over ranges among them though named CLUSTER.
    let own_names: Vec<String> = turborel::db::Database::new().settings().unwrap().into_iter().map(|l| l.definition.name).collect();
    let (own, server): (Vec<_>, Vec<_>) = listed.iter().partition(|l| own_names.contains(&l.definition.name));
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../doc/appendix/c-settings.md");
    let page = std::fs::read_to_string(path).unwrap();
    for (heading, section) in
        [("## The database's settings", appendix_section(&own)), ("## The server's settings", appendix_section(&server))]
    {
        let expected = format!("{heading}\n\n{section}");
        assert!(page.contains(&expected), "Appendix C should have, as declared:\n{expected}");
    }
    let rows = page.lines().filter(|l| l.starts_with("| ") && !l.starts_with("| Setting ")).count();
    let named = |l: &str| listed.iter().any(|s| l.starts_with(&format!("- {}. ", s.definition.name)));
    let sentences = page.lines().filter(|l| named(l)).count();
    let rules = listed.iter().filter(|l| rule_sentence(&l.definition.name).is_some_and(|r| r == l.definition.doc)).count();
    assert_eq!((rows, sentences), (listed.len(), listed.len().saturating_sub(rules)), "no setting listed that is not declared");
}

/// Verifies: [TOOL] R-DOC-8; [EXTENSION] RULES.md D36. Appendix G gives
/// each option of a table of the built-in stores its sentence as
/// INFORMATION_SCHEMA.TABLE_OPTIONS has it, and gives no option more.
#[test]
fn appendix_g_says_each_table_option_as_declared() {
    use crate::common::{rows, start};
    let db = turborel::db::Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    let server = start(&db, &[]);
    let mut c = server.connect("ann");
    c.query("CREATE TABLE ANN.R (K INTEGER)").unwrap();
    c.query("CREATE TABLE ANN.C (K INTEGER) USING COLUMNSTORE").unwrap();
    let said = rows(
        &c.query(
            "SELECT DISTINCT '- ' || TRIM(OPTION_NAME) || '. ' || DESCRIPTION FROM INFORMATION_SCHEMA.TABLE_OPTIONS \
             WHERE TABLE_NAME IN ('R', 'C') ORDER BY 1",
        )
        .unwrap(),
    );
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../doc/appendix/g-table-options.md");
    let page = std::fs::read_to_string(path).unwrap();
    for sentence in &said {
        assert!(page.lines().any(|l| l.starts_with(sentence.as_str())), "Appendix G should say, as declared:\n{sentence}");
    }
    let names: Vec<&str> = said.iter().filter_map(|s| s.split(". ").next()).collect();
    let listed = page.lines().filter(|l| names.iter().any(|n| l.starts_with(&format!("{n}. ")))).count();
    assert_eq!(listed, said.len(), "each option said once");
}

/// The settings that name an address, a path or a target, each seen by
/// the owner and the role that acts on it alone (RULES.md D3520), with
/// that role's user of `seen_by`: none of the owner's alone.
const LAYOUT: [(&str, Option<&str>); 20] = [
    ("ARCHIVE.TARGET", Some("BAK")),
    ("BACKUP.TARGETS", Some("BAK")),
    ("CLUSTER.LOG_NODES", Some("REP")),
    ("CLUSTER.RANGE_STORES", Some("REP")),
    ("CLUSTER.SEED_ARCHIVE", Some("BAK")),
    ("CLUSTER.SEED_BACKUP", Some("BAK")),
    ("CLUSTER.STORE", Some("REP")),
    ("PLUGINS.DIRECTORIES", None),
    ("PLUGINS.HOST", None),
    ("REPLICATION.CA", Some("REP")),
    ("REPLICATION.MEMBERS", Some("REP")),
    ("SERVER.DATABASES", None),
    ("SERVER.HOST", None),
    ("SERVER.PORT", None),
    ("SERVER.SOCKET", None),
    ("SERVER.TLS_CERTIFICATE", Some("OP")),
    ("SERVER.TLS_CLIENT_CA", Some("OP")),
    ("SERVER.TLS_KEY", Some("OP")),
    ("STORAGE.JOURNAL", None),
    ("STORAGE.STORE", None),
];

/// The settings every user sees, though their neighbours are hidden.
const READABLE: [&str; 7] =
    ["CLUSTER.ROLE", "DATABASE.HOLD", "DATABASE.HOLD_MESSAGE", "DATABASE.READ_ONLY", "SERVER.WORKERS", "STORAGE.MAX_BYTES", "USERS.PINNED"];

/// Verifies: [EXTENSION] RULES.md D3520, D3522. INFORMATION_SCHEMA.SETTINGS
/// shows the value, the default and the value it started with of a
/// setting that names an address, a path or a target to the owner, a
/// member's to a holder of REPLICATION_ADMIN, an operator's file to a
/// holder of OPERATOR and a backup's target, a range's seed among them,
/// to a holder of BACKUP, and
/// each as NULL to every other user, a holder of MONITOR and a user of no
/// role among them. USERS.PINNED, DATABASE.READ_ONLY, DATABASE.HOLD and
/// its message, STORAGE.MAX_BYTES, CLUSTER.ROLE and SERVER.WORKERS stay
/// every user's. The owner SYSTEM reads SERVER.WORKERS as a benchmark's
/// adapter does. Regression test (R-TEST-7). A user of no role read every
/// setting's value.
#[test]
fn a_setting_naming_the_nodes_layout_is_seen_by_whom_acts_on_it() {
    use turborel::db::Database;
    use turborel_server::server::Server;
    use turborel_test_support::database::rows;
    let db = Database::new();
    drop(Server::new(db.clone()).unwrap());
    for user in ["SYSTEM", "MON", "OP", "REP", "BAK", "DAN"] {
        db.create_user(user, b"").unwrap();
    }
    let owner = db.session("SYSTEM");
    for grant in ["GRANT MONITOR TO mon", "GRANT OPERATOR TO op", "GRANT REPLICATION_ADMIN TO rep", "GRANT BACKUP TO bak"] {
        owner.run(grant).unwrap();
    }
    owner.commit().unwrap();
    turborel_server::settings::mark_started(&db).unwrap();
    let named: Vec<String> = LAYOUT.iter().map(|(n, _)| format!("'{n}'")).chain(READABLE.iter().map(|n| format!("'{n}'"))).collect();
    let sql = format!(
        "SELECT TRIM(SETTING_NAME) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME IN ({}) \
         AND SETTING_VALUE IS NOT NULL AND DEFAULT_VALUE IS NOT NULL ORDER BY 1",
        named.join(", ")
    );
    let shown = |user: &str| rows(&db.session(user), &sql).unwrap();
    for user in ["SYSTEM", "MON", "OP", "REP", "BAK", "DAN"] {
        let sees = |by: Option<&str>| user == "SYSTEM" || by.is_some_and(|role| role == user);
        let mut expected: Vec<String> = LAYOUT.iter().filter(|(_, by)| sees(*by)).map(|(n, _)| (*n).to_owned()).collect();
        expected.extend(READABLE.iter().map(|n| (*n).to_owned()));
        expected.sort();
        assert_eq!(shown(user), expected, "{user}");
    }
    let started = "SELECT COALESCE(STARTED_VALUE, '-') FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'SERVER.HOST'";
    assert_eq!(rows(&db.session("SYSTEM"), started).unwrap(), ["127.0.0.1"]);
    assert_eq!(rows(&db.session("MON"), started).unwrap(), ["-"]);
    let workers = "SELECT SETTING_VALUE FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'SERVER.WORKERS'";
    assert_eq!(rows(&db.session("SYSTEM"), workers).unwrap(), [db.setting("SERVER.WORKERS").unwrap().to_string()]);
}

/// Verifies: [EXTENSION] RULES.md D3521, D3733. Every setting of free text, which
/// may name an address, a path or a target, that is declared as seen by
/// every user is one reviewed here, so a new one says who sees it.
/// CLUSTER.RANGES and CLUSTER.DROP_RANGES name ranges by number, no
/// address, path or target, and a client reads them to know which ranges
/// a node serves. CLUSTER.RANGE_KEEP_SECONDS names ranges and seconds
/// alone (RULES.md D3733). Each setting a holder of OPERATOR sees for its role is
/// one of the operator's.
#[test]
fn every_text_setting_seen_by_everyone_was_chosen_so() {
    use turborel::settings::{Kind, SeenBy};
    use turborel_server::server::Server;
    let db = turborel::db::Database::new();
    drop(Server::new(db.clone()).unwrap());
    let listed = db.settings().unwrap();
    let mut open: Vec<&str> = listed
        .iter()
        .filter(|l| matches!(l.definition.kind, Kind::Text { .. }) && l.definition.seen_by == SeenBy::Everyone)
        .map(|l| l.definition.name.as_str())
        .collect();
    open.sort_unstable();
    assert_eq!(
        open,
        [
            "CLUSTER.DROP_RANGES",
            "CLUSTER.RANGES",
            "CLUSTER.RANGE_KEEP_SECONDS",
            "DATABASE.HOLD_MESSAGE",
            "EXECUTOR.KERNELS",
            "GQL.GRAPH",
            "STORAGE.CHECKSUM_KEY",
            "USERS.PINNED"
        ]
    );
    let operated = listed.iter().filter(|l| l.definition.seen_by == SeenBy::Operator);
    assert!(operated.clone().count() == 3 && operated.clone().all(|l| turborel::db::operator_setting(&l.definition.name)));
}
