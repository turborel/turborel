//! Users managed by `turboreld --dir PATH user ...`, on a database no
//! server holds. The database is then served, clients proving themselves
//! by password.

use std::io::Cursor;
use std::path::Path;

#[cfg(any(unix, windows))]
use turborel_client::connection::{self, Password, Trust};
#[cfg(any(unix, windows))]
use turborel_client::scram::Scram;
use turborel_test_support::Scratch;
#[cfg(any(unix, windows))]
use turborel_test_support::client::state;
use turboreld::{Command, Config, UserCommand, parse};

/// The configuration of `line`, a command line.
fn config(line: &str) -> Config {
    let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
    match parse(&args).unwrap() {
        Command::Serve(config)
        | Command::User(config, _)
        | Command::Reseal(config, _)
        | Command::Rekey(config)
        | Command::Alone(config)
        | Command::Backup(config, _)
        | Command::Tls(config, _)
        | Command::DiscardJournal(config, _) => config,
        Command::Help | Command::Version => panic!("help"),
    }
}

/// Runs `command` on the database in `dir`, `input` its standard input. It
/// returns what it wrote, or why it failed.
fn user(dir: &Path, command: &UserCommand, input: &str) -> Result<String, String> {
    let config = config(&format!("--dir {} --set SERVER.PASSWORD_ITERATIONS=10000", dir.display()));
    let mut out = Vec::new();
    turboreld::run_user(&config, command, (&mut Cursor::new(input.as_bytes()), &mut out))?;
    Ok(String::from_utf8(out).unwrap())
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §5.4]; [DESIGN] RULES.md D43.
/// An operator adds users, each name an identifier, its password read from
/// standard input, the first made the owner. They list them, the owner
/// marked. They give one a new password, make another the owner, and drop
/// one, each change kept with the database. A user added twice, one not
/// there, the owner dropped, a name not an identifier, no password, and a
/// database kept nowhere are refused, saying why.
#[test]
fn an_operator_manages_users() {
    let scratch = Scratch::new("turboreld-users");
    let dir = scratch.path("db");
    let add = |name: &str, owner: bool| UserCommand::Add { name: name.into(), owner };
    assert_eq!(user(&dir, &add("ann", true), "ann's\n").unwrap(), "user ANN added, the owner\n");
    assert_eq!(user(&dir, &add("bob", false), "bob's\r\n").unwrap(), "user BOB added\n");
    assert_eq!(user(&dir, &UserCommand::List, "").unwrap(), "ANN (owner)\nBOB\n");
    assert_eq!(user(&dir, &UserCommand::Password { name: "bob".into() }, "new").unwrap(), "user BOB has a new password\n");
    assert_eq!(user(&dir, &UserCommand::Owner { name: "bob".into() }, "").unwrap(), "user BOB owns the database\n");
    assert!(user(&dir, &UserCommand::Drop { name: "bob".into() }, "").unwrap_err().contains("owns the database"));
    assert_eq!(user(&dir, &UserCommand::Drop { name: "ann".into() }, "").unwrap(), "user ANN dropped\n");
    assert_eq!(user(&dir, &UserCommand::List, "").unwrap(), "BOB (owner)\n");
    assert!(user(&dir, &add("bob", false), "x").unwrap_err().contains("exists already"));
    assert!(user(&dir, &UserCommand::Password { name: "carol".into() }, "x").unwrap_err().contains("no user CAROL"));
    assert!(user(&dir, &add("carol dave", false), "x").unwrap_err().contains("not an <authorization identifier>"));
    assert!(user(&dir, &add("carol", false), "\n").unwrap_err().contains("not empty"));
    assert!(user(&dir, &add("carol", false), "").unwrap_err().contains("not empty"));
    let memory = config("--memory user list");
    let refused = turboreld::run_user(&memory, &UserCommand::List, (&mut Cursor::new(&b""[..]), &mut Vec::new())).unwrap_err();
    assert!(refused.contains("--dir"), "{refused}");
}

/// Verifies: [DESIGN] RULES.md D520, D2481, D2484, D3000. With no session,
/// an operator adds a user granted MONITOR, and grants BACKUP and MONITOR
/// to another, as the owner, each a role of every database. Each user then holds its role as the owner gives
/// it, BACKUP's holder taking a restore point and MONITOR's not. A role
/// of no database's and a database with no owner are refused, saying
/// why.
#[test]
fn an_operator_grants_monitor_and_backup_offline() {
    let scratch = Scratch::new("turboreld-grants");
    let dir = scratch.path("db");
    let grant = |name: &str, role: &str, added: bool| UserCommand::Grant { name: name.into(), role: role.into(), added };
    let refused = user(&dir, &grant("ann", "MONITOR", false), "").unwrap_err();
    assert!(refused.contains("no owner"), "{refused}");
    user(&dir, &UserCommand::Add { name: "own".into(), owner: true }, "own's").unwrap();
    assert_eq!(user(&dir, &grant("ann", "MONITOR", true), "ann's").unwrap(), "user ANN added and granted MONITOR\n");
    user(&dir, &UserCommand::Add { name: "bob".into(), owner: false }, "bob's").unwrap();
    assert_eq!(user(&dir, &grant("bob", "backup", false), "").unwrap(), "user BOB granted BACKUP\n");
    assert_eq!(user(&dir, &grant("bob", "monitor", false), "").unwrap(), "user BOB granted MONITOR\n");
    assert!(user(&dir, &grant("bob", "ADMIN", false), "").unwrap_err().contains("a role of every database"));
    let db = turborel::db::Database::new();
    let fs: std::sync::Arc<dyn turborel::disk::io::FileSystem> = std::sync::Arc::new(turborel::disk::io::OsFileSystem);
    db.open_files(&fs, &dir, &turborel::db::OpenOptions::default()).unwrap();
    let (ann, bob) = (db.session("ANN"), db.session("BOB"));
    assert!(ann.may_monitor() && bob.may_monitor());
    let mut backups = bob.open_cursor("SELECT COUNT(*) FROM INFORMATION_SCHEMA.BACKUPS").unwrap();
    assert_eq!(backups.fetch().unwrap().unwrap()[0].to_string(), "0");
    drop(backups);
    bob.commit().unwrap();
    let restore_point = |s: &turborel::db::Session| s.execute("CREATE RESTORE POINT P", &mut turborel::params::Params::new()).map(drop);
    restore_point(&bob).unwrap();
    assert!(restore_point(&ann).is_err(), "MONITOR takes no restore point");
}

/// Verifies: [EXTENSION] RULES.md D3514, D3515, D3516, D2734, D3062,
/// R-DOC-8. With no session, as the Operator's Guide shows, an operator
/// adds a user that signs in by certificate alone, reading no password,
/// grants it USER_ADMIN, REPLICATION_ADMIN and OPERATOR as the owner, and
/// protects it, each saying so as printed. The database then holds the
/// user signing in by certificate, protected and granted each role. A
/// user added twice, and one not there to protect, are refused, saying
/// why.
#[test]
fn an_operator_sets_up_a_service_s_user_offline() {
    let scratch = Scratch::new("turboreld-service-user");
    let dir = scratch.path("db");
    user(&dir, &UserCommand::Add { name: "own".into(), owner: true }, "own's").unwrap();
    let svc = turboreld::parse_user(&["add", "svc", "--certificate"].map(str::to_owned)).unwrap();
    assert_eq!(svc, UserCommand::Certificate { name: "svc".into() });
    assert!(!svc.takes_password());
    assert_eq!(user(&dir, &svc, "").unwrap(), "user SVC added, signing in by certificate\n");
    for role in ["user_admin", "replication_admin", "operator"] {
        let grant = UserCommand::Grant { name: "svc".into(), role: role.into(), added: false };
        assert_eq!(user(&dir, &grant, "").unwrap(), format!("user SVC granted {}\n", role.to_uppercase()));
    }
    let protect = turboreld::parse_user(&["protect", "svc"].map(str::to_owned)).unwrap();
    assert_eq!(protect, UserCommand::Protect { name: "svc".into() });
    assert_eq!(user(&dir, &protect, "").unwrap(), "user SVC protected\n");
    assert!(user(&dir, &svc, "").unwrap_err().contains("exists already"));
    assert!(user(&dir, &UserCommand::Protect { name: "nobody".into() }, "").unwrap_err().contains("no user NOBODY"));
    let db = turborel::db::Database::new();
    let fs: std::sync::Arc<dyn turborel::disk::io::FileSystem> = std::sync::Arc::new(turborel::disk::io::OsFileSystem);
    db.open_files(&fs, &dir, &turborel::db::OpenOptions::default()).unwrap();
    assert_eq!(db.sign_in("SVC").unwrap(), Some(turborel::db::SignIn::Certificate));
    assert!(db.is_protected("SVC").unwrap());
    let session = db.session("SVC");
    let mut cursor = session.open_cursor("SELECT ROLE_NAME FROM INFORMATION_SCHEMA.APPLICABLE_ROLES ORDER BY ROLE_NAME").unwrap();
    let mut roles = Vec::new();
    while let Some(row) = cursor.fetch().unwrap() {
        roles.push(row[0].to_string().trim_end().to_owned());
    }
    assert_eq!(roles, ["OPERATOR", "REPLICATION_ADMIN", "USER_ADMIN"]);
}

/// Verifies: [DESIGN] RULES.md D43. The verifiers a server makes, of the
/// users SQL creates, take the iterations SERVER.PASSWORD_ITERATIONS is
/// set to on its command line, over what the database keeps, as an
/// operator's do.
#[cfg(any(unix, windows))]
#[test]
fn a_verifier_takes_the_iterations_set_as_it_starts() {
    let scratch = Scratch::new("turboreld-iterations");
    let dir = scratch.path("db");
    let socket = scratch.socket("s");
    user(&dir, &UserCommand::Add { name: "ann".into(), owner: true }, "ann's").unwrap();
    let line = format!(
        "--dir {} --set SERVER.HOST= --set SERVER.SOCKET={} --set SERVER.PASSWORD_ITERATIONS=20000",
        dir.display(),
        socket.display()
    );
    let served = config(&line);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        turboreld::run(&served, |_| tell.send(()).unwrap(), (async { drop(stopped.await) }, std::future::pending()))
    });
    told.recv().unwrap();
    let mut c = connection::connect_local(&socket, "ann", &mut Password("ann's".into())).unwrap();
    c.query("CREATE USER bob PASSWORD 'bob''s'").unwrap();
    c.terminate().unwrap();
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
    let db = turborel::db::Database::new();
    let fs: std::sync::Arc<dyn turborel::disk::io::FileSystem> = std::sync::Arc::new(turborel::disk::io::OsFileSystem);
    db.open_files(&fs, &dir, &turborel::db::OpenOptions::default()).unwrap();
    for (name, iterations) in [("ANN", 10_000), ("BOB", 20_000)] {
        let verifier = String::from_utf8(db.verifier(name).unwrap().unwrap()).unwrap();
        assert!(verifier.starts_with(&format!("$scram-sha-256$i={iterations}$")), "{name}: {verifier}");
    }
    db.close().unwrap();
}

/// Verifies: [DESIGN] RULES.md D36, D43. `--memory --owner NAME` makes
/// NAME, of the password read before the server starts, the first user
/// and owner of a database kept nowhere, as it is served. NAME proves
/// itself by that password, sets the database's settings and manages
/// users in SQL, who prove themselves by password or SCRAM-SHA-256.
/// Without the password read, the server does not start.
/// Regression test (R-TEST-7): a database kept nowhere had no owner, and
/// could have none, so no one could configure it in SQL.
#[cfg(any(unix, windows))]
#[test]
fn a_database_kept_nowhere_is_given_its_owner() {
    let scratch = Scratch::new("turboreld-owner");
    let socket = scratch.socket("s");
    let line =
        format!("--memory --owner ann --set SERVER.HOST= --set SERVER.SOCKET={} --set SERVER.PASSWORD_ITERATIONS=10000", socket.display());
    let unread = config(&line);
    let failed = turboreld::run(&unread, |_| panic!("not listening"), (async {}, std::future::pending())).unwrap_err();
    assert!(failed.contains("password is read before the server starts"), "{failed}");
    let mut served = config(&line);
    assert_eq!(format!("{:?}", served.owner), "Some(Owner(ann))");
    turboreld::read_owner_password(&mut served, &mut Cursor::new(&b"ann's\n"[..])).unwrap();
    assert_eq!(format!("{:?}", served.owner), "Some(Owner(ann))", "never the password");
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        turboreld::run(&served, |_| tell.send(()).unwrap(), (async { drop(stopped.await) }, std::future::pending()))
    });
    told.recv().unwrap();
    let mut c = connection::connect_local(&socket, "ann", &mut Password("ann's".into())).unwrap();
    assert_eq!(c.authorization(), "ANN");
    c.query("SET DATABASE SERVER.MAX_CONNECTIONS = 9").unwrap();
    c.query("CREATE USER bob PASSWORD 'bob''s'").unwrap();
    c.terminate().unwrap();
    let scram = connection::connect_local(&socket, "bob", &mut Scram::new("bob's")).unwrap();
    assert_eq!(scram.authorization(), "BOB", "by SCRAM-SHA-256, which the program serves too");
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// Verifies: [DESIGN] RULES.md D43. A database whose users an operator
/// added is served. With SERVER.TRUST_LOCAL OFF, its default, a client
/// proves itself by its password over a Unix socket or named pipe, and
/// trust is not served (SQLSTATE 28000). User commands are refused on a
/// database a server holds.
#[cfg(any(unix, windows))]
#[test]
fn users_an_operator_added_connect_by_password() {
    let scratch = Scratch::new("turboreld-served");
    let dir = scratch.path("db");
    let socket = scratch.socket("s");
    user(&dir, &UserCommand::Add { name: "ann".into(), owner: true }, "ann's").unwrap();
    // SERVER.TRUST_LOCAL is OFF by default.
    let line = format!("--dir {} --set SERVER.HOST= --set SERVER.SOCKET={}", dir.display(), socket.display());
    let served = config(&line);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        turboreld::run(&served, |_| tell.send(()).unwrap(), (async { drop(stopped.await) }, std::future::pending()))
    });
    told.recv().unwrap();
    let c = connection::connect_local(&socket, "ann", &mut Password("ann's".into())).unwrap();
    assert_eq!(c.authorization(), "ANN");
    c.terminate().unwrap();
    assert_eq!(state(&connection::connect_local(&socket, "ann", &mut Trust).err().unwrap()).0, "28000", "no trust");
    assert!(user(&dir, &UserCommand::List, "").unwrap_err().contains("locked"), "held by the server");
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}
