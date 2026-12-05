//! The server's settings, which are the database's own.

/// Verifies: [DESIGN] RULES.md D36, D42. The server's settings are the
/// database's, listed with the others. Where it listens takes effect as
/// it starts, and its limits for each statement. A value out of range is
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
/// (RULES.md D1551). It lists no setting that is not declared.
#[test]
fn appendix_c_lists_every_setting_as_declared() {
    let db = turborel::db::Database::new();
    turborel_server::settings::declare(&db).unwrap();
    turborel_server::databases::declare(&db).unwrap();
    let mut listed = db.settings().unwrap();
    listed.sort_by(|a, b| a.definition.name.cmp(&b.definition.name));
    let (server, own): (Vec<_>, Vec<_>) =
        listed.iter().partition(|l| ["SERVER.", "REPLICATION.", "CLUSTER."].iter().any(|p| l.definition.name.starts_with(p)));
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
