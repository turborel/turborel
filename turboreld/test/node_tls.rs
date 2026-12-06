//! A node's own certificates and key, which `turboreld tls init` writes in
//! the database's directory, are the node's and never the database's
//! state (RULES.md D3510). A backup carries none of them and a restore
//! makes none, and a member fetching the database from a primary that
//! holds them takes none. A directory `tls init` made a database in, kept
//! by no group, records so in its member file and is not started as a
//! member (RULES.md D3670), and one made before that record was kept is
//! refused by its log, which is no replica's journal (RULES.md D3511).

use std::io::Cursor;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use turborel::db::{Database, MEMBER_FILE};
use turborel::disk::io::OsFileSystem;
use turborel::hash::xxhash::Xxh3Hash;
use turborel::log::{FileLog, FileLogOptions};
use turborel_client::connection::{self, Trust};
use turborel_test_support::Scratch;
use turborel_test_support::client::{done, rows};
use turborel_test_support::tls::pki;
use turboreld::{Command, Config, UserCommand};

use crate::program::{Running, config, running};
use crate::replication::{connect, done_at, eventually, line, rows_at};

/// How long a node refused as it starts is given to stop.
const PATIENCE: Duration = Duration::from_secs(60);

/// The words of `line`, split at spaces.
fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

/// Runs `tls init` on the database of the command line `line`.
fn tls_init(line: &[String]) -> Result<(), String> {
    let mut words = line.to_vec();
    words.extend(["tls".to_owned(), "init".to_owned()]);
    let Command::Tls(config, init) = turboreld::parse(&words).unwrap() else { panic!("tls init") };
    turboreld::run_tls_init(&config, &init, &mut Vec::new())
}

/// Runs the backup's command `line`, and gives what it wrote.
fn backup_command(line: &str) -> Result<String, String> {
    let Command::Backup(config, command) = turboreld::parse(&words(line)).unwrap() else { panic!("a backup's command") };
    let mut out = Vec::new();
    turboreld::run_backup(&config, &command, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

/// Serves `config`, runs each of `queries` as X over TCP, each to be done,
/// then stops. It returns what the last gave.
fn served(config: Config, queries: &[&str]) -> Vec<String> {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        turboreld::run(&config, |at| tell.send(at.to_vec()).unwrap(), (async { drop(stopped.await) }, std::future::pending()))
    });
    let at: SocketAddr = told.recv().unwrap()[0].parse().unwrap();
    let mut c = connection::connect(at, "X", &mut Trust).unwrap();
    let mut last = Vec::new();
    for query in queries {
        let outcome = c.query(query).unwrap();
        last = if query.starts_with("SELECT") { rows(&outcome) } else { vec![done(&outcome).to_string()] };
    }
    c.terminate().unwrap();
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
    last
}

/// Verifies: [DESIGN] RULES.md D3510, D3215. A database `tls init` made a
/// certificate authority of its own is backed up by BACKUP DATABASE, and
/// `--verify-backup` finds the backup sound. Restored into a new
/// directory, it holds its rows and no `tls/`, its member file records a
/// database kept alone (RULES.md D3670), and `tls init` there makes the
/// restored node certificates of its own.
/// Regression test (R-TEST-7): the backup failed, SQLCODE -910, as
/// `tls/ca.pem` was a file of no kind the database knows.
#[test]
fn a_database_with_its_own_certificates_is_backed_up_and_restored() {
    let scratch = Scratch::new("turboreld-node-tls-backup");
    let (dir, target, back) = (scratch.path("db"), scratch.path("target"), scratch.path("back"));
    let base = format!("--dir {} --set SERVER.PASSWORD_ITERATIONS=10000", dir.display());
    let Command::User(owner, add) = turboreld::parse(&words(&format!("{base} user add X --owner"))).unwrap() else { panic!("user add") };
    assert_eq!(add, UserCommand::Add { name: "X".into(), owner: true });
    turboreld::run_user(&owner, &add, (&mut Cursor::new(&b"pw\n"[..]), &mut Vec::new())).unwrap();
    tls_init(&words(&format!("--dir {}", dir.display()))).unwrap();
    assert!(dir.join("tls").join("ca.pem").exists());
    let server = format!("{base} --set SERVER.PORT=0 --set SERVER.TRUST_LOCAL=ON");
    let backup = format!("BACKUP DATABASE TO '{}'", target.display());
    let queries = [
        "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)",
        "INSERT INTO T VALUES (1)",
        "COMMIT",
        &backup,
        "SELECT TRIM(STATE) FROM INFORMATION_SCHEMA.BACKUPS",
    ];
    assert_eq!(served(config(&words(&server)), &queries), ["COMPLETED"]);
    let verified = backup_command(&format!("--verify-backup {}", target.display())).unwrap();
    assert!(verified.starts_with("the backup is sound"), "{verified}");
    let restored = backup_command(&format!("--dir {} --restore {}", back.display(), target.display())).unwrap();
    assert!(restored.starts_with("restored B"), "{restored}");
    assert!(!back.join("tls").exists(), "a restore makes no tls/");
    assert_eq!(member_file(&back), "standalone\n", "a restore records a database kept alone (RULES.md D3670)");
    tls_init(&words(&format!("--dir {}", back.display()))).unwrap();
    assert!(back.join("tls").join("ca.pem").exists());
    let again = format!("--dir {} --set SERVER.PORT=0 --set SERVER.TRUST_LOCAL=ON", back.display());
    assert_eq!(served(config(&words(&again)), &["SELECT K FROM X.T"]), ["1"]);
}

/// The command line `line` without the settings naming a replica, so its
/// database is opened as itself.
fn alone(line: &[String]) -> Vec<String> {
    let names_replica = |set: &str| set.starts_with("REPLICATION.REPLICA=") || set.starts_with("REPLICATION.MEMBERS=");
    let mut kept = Vec::new();
    let mut at = 0;
    while at < line.len() {
        if line[at] == "--set" && line.get(at + 1).is_some_and(|set| names_replica(set)) {
            at += 2;
        } else {
            kept.push(line[at].clone());
            at += 1;
        }
    }
    kept
}

/// Stops the program `node`.
fn stop(node: Running) {
    let (_, stop, thread) = node;
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// Verifies: [DESIGN] RULES.md D3510, D57. A database `tls init` made a
/// certificate authority of its own is served, made a group of two in
/// place, and member 2, started over an empty directory, joins by fetching
/// the primary's database, told as `state_installed`. It holds every row,
/// its owner signs in there, and it holds no `tls/` of the primary's.
/// The first's member file records a database kept alone, then the member
/// it took made a group in place, and member 2's records a member from its
/// first start, kept as it installs the primary's state (RULES.md D3670).
/// Regression test (R-TEST-7): the export the state transfer serves
/// refused `tls/ca.pem`, so no member could be seeded from such a primary.
/// Regression test (R-TEST-7): the log was read as soon as member 2
/// showed the rows, and under load `state_installed` was not written yet.
/// Regression test (R-TEST-7): the first's port was let go as its command
/// line was made, long before the change of members made it listen there,
/// and under load another test process took it meanwhile.
#[test]
fn a_member_fetches_the_database_of_a_primary_with_its_own_certificates() {
    let scratch = Scratch::new("turboreld-node-tls-transfer");
    let pki = pki("turboreld-node-tls-transfer-pki");
    let ports = turborel_test_support::ports::ports(2);
    let first_line = alone(&line(&scratch, (1, &ports), &pki));
    tls_init(&first_line).unwrap();
    let first_dir = scratch.path("node1");
    assert!(first_dir.join("tls").join("ca.pem").exists());
    assert_eq!(member_file(&first_dir), "standalone\n");
    let mut first = config(&first_line);
    first.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
    let first = running(first);
    assert!(done_at(&first, "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL UNIQUE)"));
    assert!(done_at(&first, "INSERT INTO T VALUES (1), (2)") && done_at(&first, "COMMIT WORK"));
    let members = ports.iter().enumerate().map(|(k, p)| format!("{}=localhost:{p}", k + 1)).collect::<Vec<_>>().join(",");
    // Its port is let go as it is about to listen there (RULES.md D3230).
    turborel_test_support::ports::release(ports[0]);
    let mut owner = connect(&first, "OWNER");
    owner.query(&format!("ALTER DATABASE REPLICATION MEMBERS '{members}'")).unwrap();
    drop(owner.terminate());
    assert_eq!(member_file(&first_dir), format!("1=localhost:{}\n", ports[0]));
    let second = running(config(&line(&scratch, (2, &ports), &pki)));
    let read = "SELECT K FROM T ORDER BY K";
    assert!(eventually(|| rows_at(&second, "X", read) == ["1", "2"]), "member 2 joined");
    // Told once the install is done, so after its rows may be seen, and
    // written by the log's own thread in its time.
    let installed = || std::fs::read_to_string(scratch.path("node2.log")).unwrap().contains(r#""change":"state_installed""#);
    assert!(eventually(installed), "state_installed told");
    // The owner fetched with the database signs in at member 2, where it
    // was refused, SQLSTATE 28000, while no state was installed.
    let mut signed_in = connect(&second, "OWNER");
    assert!(signed_in.query("COMMIT WORK").is_ok());
    signed_in.terminate().unwrap();
    assert!(!scratch.path("node2").join("tls").exists(), "the primary's own files stay its own");
    assert_eq!(member_file(&scratch.path("node2")), "member\n");
    stop(second);
    stop(first);
}

/// What `turboreld` started with `line` ends with, within `PATIENCE`.
fn started(line: &[String]) -> Result<(), String> {
    let node = config(line);
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        let ended = turboreld::run(&node, |_| {}, (std::future::pending(), std::future::pending()));
        drop(tell.send(ended));
    });
    told.recv_timeout(PATIENCE).expect("a node over a database kept alone is refused as it starts")
}

/// The text of the member file of `dir`.
fn member_file(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(MEMBER_FILE)).unwrap()
}

/// Verifies: [EXTENSION] RULES.md D3670, D2930. A directory `tls init`
/// made a database in, kept by no group, records so in its member file.
/// Started as member 3 of a group of three, it is refused as it starts,
/// saying how a database kept alone becomes a member, and is left as it
/// was: started as itself, it serves.
/// Regression test (R-TEST-7): the node failed with "a stored replication
/// journal entry is malformed", SQLSTATE TB916, saying nothing of why.
#[test]
fn a_database_kept_alone_is_not_started_as_a_member() {
    let scratch = Scratch::new("turboreld-node-tls-alone");
    let pki = pki("turboreld-node-tls-alone-pki");
    let ports = turborel_test_support::ports::ports(3);
    let member = line(&scratch, (3, &ports), &pki);
    tls_init(&alone(&member)).unwrap();
    assert_eq!(member_file(&scratch.path("node3")), "standalone\n");
    let refused = started(&member).unwrap_err();
    assert!(refused.contains("is not started as a member"), "{refused}");
    assert!(refused.contains("ALTER DATABASE REPLICATION MEMBERS"), "{refused}");
    let itself = running(config(&alone(&member)));
    stop(itself);
    assert!(Path::new(&scratch.path("node3")).join("tls").join("key.pem").exists());
}

/// Verifies: [EXTENSION] RULES.md D3670. A database kept by no group whose
/// log holds no record, which reads as a replica's journal holding none,
/// started as member 3 of a group of three, is refused as it starts by the
/// record of its member file, and its catalog and data are left in place.
/// Regression test (R-TEST-7): its log passed the journal's check, so the
/// member's start took the database's files for a member's that lost its
/// journal, and cleared them to fetch the group's state.
#[test]
fn a_database_with_a_log_like_a_journal_is_not_started_as_a_member() {
    let scratch = Scratch::new("turboreld-node-tiny-log");
    let pki = pki("turboreld-node-tiny-log-pki");
    let ports = turborel_test_support::ports::ports(3);
    let member = line(&scratch, (3, &ports), &pki);
    let dir = scratch.path("node3");
    let db = Database::open(&dir).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    db.close().unwrap();
    std::fs::remove_dir_all(dir.join("log")).unwrap();
    drop(FileLog::create(Arc::new(OsFileSystem), &dir.join("log"), Arc::new(Xxh3Hash), FileLogOptions::default()).unwrap());
    let refused = started(&member).unwrap_err();
    assert!(refused.contains("is not started as a member"), "{refused}");
    assert!(dir.join("catalog.0").exists() && dir.join("data").exists(), "the database's files stay");
    assert_eq!(member_file(&dir), "standalone\n");
}

/// Verifies: [EXTENSION] RULES.md D3511, D3670. A directory `tls init` made
/// a database in whose member file is gone, as one made before the record
/// was kept, started as a member, is refused by the second line, its log
/// read as no replica's journal, saying how a database kept alone becomes
/// a member.
#[test]
fn a_directory_made_before_the_record_is_refused_by_its_journal() {
    let scratch = Scratch::new("turboreld-node-tls-before");
    let pki = pki("turboreld-node-tls-before-pki");
    let ports = turborel_test_support::ports::ports(3);
    let member = line(&scratch, (3, &ports), &pki);
    tls_init(&alone(&member)).unwrap();
    std::fs::remove_file(scratch.path("node3").join(MEMBER_FILE)).unwrap();
    let refused = started(&member).unwrap_err();
    assert!(refused.contains("is no replica's journal"), "{refused}");
    assert!(refused.contains("ALTER DATABASE REPLICATION MEMBERS"), "{refused}");
}
