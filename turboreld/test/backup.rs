//! The program's backups (RULES.md D160, D161, D164). An encrypted
//! database served is backed up by its owner in SQL, the backup's objects
//! encrypted too; `--verify-backup` checks it; `--restore` restores it
//! into a new directory, which the program then serves. A restore to a
//! target takes the backup that reaches it, and says which and why
//! (D1590, D1591).

use std::io::Cursor;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, mpsc};

use turborel::clock::FixedClock;
use turborel_client::connection::{self, Trust};
use turborel_test_support::Scratch;
use turborel_test_support::client::{done, rows};
use turborel_test_support::restores::{SECOND, held, made};
use turboreld::{BackupCommand, Command, Config, UserCommand};

/// The command line `line`, its words split at spaces.
fn parsed(line: &str) -> Result<Command, String> {
    turboreld::parse(&line.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
}

/// The configuration and command of a backup's command line `line`.
fn backup_command(line: &str) -> (Config, BackupCommand) {
    match parsed(line).unwrap() {
        Command::Backup(config, command) => (config, command),
        Command::Serve(_)
        | Command::User(..)
        | Command::Reseal(..)
        | Command::Rekey(_)
        | Command::DiscardJournal(..)
        | Command::Alone(_)
        | Command::Tls(..)
        | Command::Help
        | Command::Version => {
            panic!("not a backup's command")
        }
    }
}

/// The configuration of a server's command line `line`.
fn config(line: &str) -> Config {
    match parsed(line).unwrap() {
        Command::Serve(config) | Command::User(config, _) => config,
        Command::Backup(..)
        | Command::Reseal(..)
        | Command::Rekey(_)
        | Command::DiscardJournal(..)
        | Command::Alone(_)
        | Command::Tls(..)
        | Command::Help
        | Command::Version => {
            panic!("not a server")
        }
    }
}

/// Serves `config`, runs each of `queries` as the user X over TCP, each to
/// be done, then stops. It returns the rows of the last, if it has any.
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

/// Whether some file under `dir` holds `bytes`.
fn holds(dir: &Path, bytes: &[u8]) -> bool {
    std::fs::read_dir(dir).unwrap().any(|e| {
        let path = e.unwrap().path();
        if path.is_dir() { holds(&path, bytes) } else { std::fs::read(&path).unwrap().windows(bytes.len()).any(|w| w == bytes) }
    })
}

/// Verifies: [EXTENSION] RULES.md D160, D161, D164. BACKUP DATABASE, run by
/// the owner of a database encrypted by ChaCha20-Poly1305 under L, writes
/// a backup none of whose objects holds a row's text in the clear.
/// `--verify-backup` with the keys finds it sound, and without them is
/// refused. `--restore` restores it into a new directory, served then with
/// the rows committed before it. A restore into a directory there already
/// is refused.
#[test]
fn an_encrypted_backup_is_restored_by_the_program() {
    let scratch = Scratch::new("turboreld-backup");
    let (dir, keys, target) = (scratch.path("db"), scratch.path("keys"), scratch.path("target"));
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(keys.join("L"), "0b".repeat(32)).unwrap();
    let base = format!("--dir {} --keys {}", dir.display(), keys.display());
    let owner =
        config(&format!("{base} --set STORAGE.ENCODINGS=chacha20-poly1305:L --set SERVER.PASSWORD_ITERATIONS=10000 user add X --owner"));
    turboreld::run_user(&owner, &UserCommand::Add { name: "X".into(), owner: true }, (&mut Cursor::new(&b"pw\n"[..]), &mut Vec::new()))
        .unwrap();
    let server = format!("{base} --set SERVER.PORT=0 --set SERVER.TRUST_LOCAL=ON");
    let backup = format!("BACKUP DATABASE TO '{}' LABEL 'nightly'", target.display());
    let shown = "SELECT TRIM(KIND), TRIM(STATE), TRIM(LABEL) FROM INFORMATION_SCHEMA.BACKUPS";
    let queries = [
        "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER, S VARCHAR(20))",
        "INSERT INTO T VALUES (1, 'plainly secret')",
        "COMMIT",
        &backup,
        shown,
    ];
    assert_eq!(served(config(&server), &queries), ["FULL,COMPLETED,nightly"]);
    assert!(!holds(&target, b"plainly secret"), "the backup is encrypted");
    let mut out = Vec::new();
    let (verify, command) = backup_command(&format!("--keys {} --verify-backup {}", keys.display(), target.display()));
    turboreld::run_backup(&verify, &command, &mut out).unwrap();
    assert!(String::from_utf8(out).unwrap().starts_with("the backup is sound: 1 backups"));
    let (keyless, command) = backup_command(&format!("--verify-backup {}", target.display()));
    assert!(turboreld::run_backup(&keyless, &command, &mut Vec::new()).unwrap_err().contains("not sound"));
    let back = scratch.path("back");
    let (restore, command) = backup_command(&format!("--dir {} --keys {} --restore {}", back.display(), keys.display(), target.display()));
    let mut out = Vec::new();
    turboreld::run_backup(&restore, &command, &mut out).unwrap();
    assert!(String::from_utf8(out).unwrap().starts_with("restored B"));
    let again = format!("--dir {} --keys {} --set SERVER.PORT=0 --set SERVER.TRUST_LOCAL=ON", back.display(), keys.display());
    assert_eq!(served(config(&again), &["SELECT K, TRIM(S) FROM X.T"]), ["1,plainly secret"]);
    assert!(turboreld::run_backup(&restore, &command, &mut Vec::new()).unwrap_err().contains("there already"));
}

/// Verifies: [EXTENSION] RULES.md D164. The command line of a restore
/// names its target and where recovery stops, a time as a timestamp of
/// UTC. One stopping at a time or a restore point names the archive. An
/// option of a restore is refused after `--verify-backup`.
#[test]
fn a_restore_s_command_line_names_where_it_stops() {
    let words = ["--dir", "d", "--restore", "t", "--archive", "a", "--until-time", "1970-01-01 00:00:01"].map(str::to_owned);
    let Ok(Command::Backup(_, BackupCommand::Restore { target, .. })) = turboreld::parse(&words) else { panic!("a restore") };
    assert_eq!(format!("{target:?}"), "Time(1000000)");
    assert_eq!(turboreld::instant("1970-01-01 01:00:00+01:00"), Ok(0));
    assert!(parsed("--dir d --restore t --until-point p").unwrap_err().contains("--archive"));
    assert!(parsed("--verify-backup t --archive a").unwrap_err().contains("not an option"));
    assert!(parsed("--dir d --restore").unwrap_err().contains("needs a backup target"));
}

/// `turboreld --dir DIR --restore BACKUPS --archive ARCHIVE`, with
/// `--backup` if `backup` names one, and the two words of `target`. The
/// line it writes, or why it failed.
fn restore_line(dir: &Path, (backups, archive): (&str, &str), backup: Option<&String>, target: [&str; 2]) -> Result<String, String> {
    let mut words =
        vec!["--dir".to_owned(), dir.display().to_string(), "--restore".into(), backups.into(), "--archive".into(), archive.into()];
    if let Some(id) = backup {
        words.extend(["--backup".to_owned(), id.clone()]);
    }
    words.extend(target.map(str::to_owned));
    let Command::Backup(config, command) = turboreld::parse(&words)? else { panic!("a restore") };
    let mut out = Vec::new();
    turboreld::run_backup(&config, &command, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

/// Verifies: [EXTENSION] RULES.md D1590, D1591, D164. `turboreld
/// --restore` of the backup sequence of restores.rs with no `--backup`, to restore
/// point P's position, to the time between P and row 2, and to P, restores
/// backup one, the newest that ended before each, saying so, and holds
/// row 1 alone. With `--backup` naming one it does too, saying it was
/// named. Naming two, which holds row 2, each is refused with SQLSTATE
/// TBB02, and nothing is restored.
///
/// Regression test (R-TEST-7). The newest backup was restored whatever the
/// target, so the position and the time held row 2, and the program
/// exited 0.
#[test]
fn the_program_restores_the_backup_its_target_reaches() {
    let scratch = Scratch::new("turboreld-choice");
    let clock = Arc::new(FixedClock::at(SECOND));
    let made = made(&scratch.path("sequence"), &clock);
    let (backups, archive) = (made.location.trim_start_matches("dir:"), made.archive.trim_start_matches("dir:"));
    let point = made.point.0.to_string();
    let targets = [["--until-lsn", point.as_str()], ["--until-time", "1970-01-01 00:00:05"], ["--until-point", "P"]];
    let [one, two] = &made.ids;
    for (n, target) in targets.into_iter().enumerate() {
        for (k, (backup, said)) in
            [(None, "the newest backup that ended before the target"), (Some(one), "the backup named")].into_iter().enumerate()
        {
            let dir = scratch.path(&format!("back{n}-{k}"));
            let line = restore_line(&dir, (backups, archive), backup, target).unwrap();
            assert!(line.starts_with(&format!("restored {one} ({said}) into ")), "{line}");
            assert_eq!(held(&dir, &clock), ["1"], "{line}");
        }
        let dir = scratch.path(&format!("two{n}"));
        let refused = restore_line(&dir, (backups, archive), Some(two), target).unwrap_err();
        assert!(refused.contains("TBB02"), "{refused}");
        assert!(!dir.exists());
    }
}

/// The ids of APP.T in the database at `dir` of the store at `store`,
/// opened as a server given STORAGE.STORE opens it, and closed after.
fn held_in_store(dir: &Path, store: &str) -> Vec<String> {
    let db = turborel::db::Database::new();
    db.set_setting("STORAGE.STORE", &turborel::value::Value::Char(store.into())).unwrap();
    let fs = db.file_system().unwrap();
    db.open_files(&fs, dir, &turborel::db::OpenOptions::default()).unwrap();
    let mut ids = Vec::new();
    {
        let s = db.session("APP");
        let mut cursor = s.open_cursor("SELECT ID FROM T ORDER BY ID").unwrap();
        while let Some(row) = cursor.fetch().unwrap() {
            ids.extend(row.iter().map(ToString::to_string));
        }
    }
    db.close().unwrap();
    ids
}

/// Verifies: [EXTENSION] RULES.md D3591. `turboreld --restore` given
/// STORAGE.STORE by `--set` restores the newest backup into the space of
/// `--dir` in that store, saying so, and a database given the same
/// STORAGE.STORE opens it from the store holding the rows a restore of
/// that backup into a directory holds. Run again, it is refused, as a
/// database is there.
#[test]
fn the_program_restores_into_a_store() {
    let scratch = Scratch::new("turboreld-store-restore");
    let clock = Arc::new(FixedClock::at(SECOND));
    let made = made(&scratch.path("sequence"), &clock);
    let backups = made.location.trim_start_matches("dir:");
    std::fs::create_dir_all(scratch.path("store")).unwrap();
    let store = format!("dir:{}", scratch.path("store").display());
    let (dir, plain) = (scratch.path("back"), scratch.path("plain"));
    let (into_store, command) = backup_command(&format!("--dir {} --set STORAGE.STORE={store} --restore {backups}", dir.display()));
    let mut out = Vec::new();
    turboreld::run_backup(&into_store, &command, &mut out).unwrap();
    let line = String::from_utf8(out).unwrap();
    assert!(line.starts_with(&format!("restored {} (the newest backup) into ", made.ids[1])), "{line}");
    let (into_dir, plainly) = backup_command(&format!("--dir {} --restore {backups}", plain.display()));
    turboreld::run_backup(&into_dir, &plainly, &mut Vec::new()).unwrap();
    let expected = held(&plain, &clock);
    assert_ne!(expected, Vec::<String>::new());
    assert_eq!(held_in_store(&dir, &store), expected);
    let refused = turboreld::run_backup(&into_store, &command, &mut Vec::new()).unwrap_err();
    assert!(refused.contains("there already"), "{refused}");
}
