//! Unit tests of `turboreld`'s command line (RULES.md R-TEST-1, R-TEST-2).

use std::sync::Mutex;

use turborel::backup::seed::RecoveryTarget;
use turborel::log::Lsn;

use super::*;

fn args(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

fn config(line: &str) -> Config {
    match parse(&args(line)).unwrap() {
        Command::Serve(config) => config,
        Command::Help
        | Command::Version
        | Command::User(..)
        | Command::Reseal(..)
        | Command::Rekey(..)
        | Command::DiscardJournal(..)
        | Command::Alone(..)
        | Command::Backup(..)
        | Command::Tls(..) => {
            panic!("not a server")
        }
    }
}

/// Verifies: [EXTENSION] RULES.md D3594. `--discard-journal` takes the id
/// of one journal, no more and no less.
#[test]
fn the_command_line_gives_up_one_journal() {
    assert!(matches!(parse(&args("--dir /var/db --discard-journal 0a1b")), Ok(Command::DiscardJournal(_, id)) if id == "0a1b"));
    assert!(parse(&args("--dir /var/db --discard-journal")).is_err());
    assert!(parse(&args("--dir /var/db --discard-journal 0a1b more")).is_err());
}

/// Verifies: [DESIGN] RULES.md D36, D42. The command line names a database
/// kept in a directory or nowhere. It names settings to set, in order,
/// each value a whole number, another number, or else a word, an empty one
/// too.
#[test]
fn the_command_line_names_the_database_and_its_settings() {
    let kept = config("--dir /var/db");
    assert_eq!(kept.store, Store::Dir(PathBuf::from("/var/db")));
    assert!(kept.settings.is_empty());
    let set = config("--memory --set SERVER.WORKERS=3 --set x=1.5 --set SESSION.COMMIT_AT_END=off --set SERVER.HOST=");
    assert_eq!(set.store, Store::Memory);
    let given: Vec<String> = set.settings.iter().map(|(name, value)| format!("{name}={value}")).collect();
    assert_eq!(given, ["SERVER.WORKERS=3", "x=1.5", "SESSION.COMMIT_AT_END=off", "SERVER.HOST="]);
    assert!(matches!(parse(&args("--memory --help")), Ok(Command::Help)));
    assert!(matches!(parse(&args("--dir /var/db --keys k rekey")), Ok(Command::Rekey(_))));
    assert!(parse(&args("--dir /var/db rekey now")).unwrap_err().contains("rekey takes nothing"));
    assert!(parse(&args("--memory --owner ann rekey")).unwrap_err().contains("--owner"));
    assert!(matches!(parse(&args("--version")), Ok(Command::Version)));
}

/// Verifies: [DESIGN] RULES.md D42. A command line is refused, saying why,
/// with no database named, two named, an option without its value, an
/// unknown option, or a setting not NAME=VALUE.
#[test]
fn a_wrong_command_line_says_what_is_wrong() {
    let wrong = |line: &str| parse(&args(line)).unwrap_err();
    assert!(wrong("--set A=1").contains("--dir or --memory"));
    assert!(wrong("--memory --dir x").contains("once"));
    assert!(wrong("--memory --memory").contains("once"));
    assert!(wrong("--dir").contains("--dir needs a value"));
    assert!(wrong("--memory --verbose").contains("--verbose is not an option"));
    assert!(wrong("--memory --set SERVER.WORKERS").contains("NAME=VALUE"));
}

/// Verifies: [DESIGN] RULES.md D36, D42. `--config FILE` names the file of
/// settings, not read yet, for a server or a user command. It is refused,
/// saying why, given twice or without its file.
#[test]
fn a_configuration_file_is_named_once() {
    assert_eq!(config("--memory --config /etc/t.toml").file, Some(PathBuf::from("/etc/t.toml")));
    assert_eq!(config("--memory").file, None);
    let Command::User(named, _) = parse(&args("--dir /db --config c.toml user list")).unwrap() else { panic!("a user command") };
    assert_eq!(named.file, Some(PathBuf::from("c.toml")));
    let wrong = |line: &str| parse(&args(line)).unwrap_err();
    assert!(wrong("--memory --config a --config b").contains("one --config file, once"));
    assert!(wrong("--memory --config").contains("--config needs a value"));
}

/// Verifies: [DESIGN] RULES.md D43, D57. `--owner NAME` names the owner of
/// a database served, kept nowhere or, replicated, in a directory, its
/// password not read yet. It is refused, saying why, with a command on the
/// directory, or without its name.
#[test]
fn an_owner_is_named_for_a_database_served() {
    let named = config("--memory --owner ann");
    assert_eq!(named.owner, Some(Owner { name: "ann".into(), password: None }));
    assert_eq!(config("--dir /db --owner ann").owner, Some(Owner { name: "ann".into(), password: None }));
    assert_eq!(config("--memory").owner, None);
    let wrong = |line: &str| parse(&args(line)).unwrap_err();
    for line in ["--dir /db --owner ann user list", "--dir /db --owner ann rekey", "--memory --owner ann user list"] {
        assert!(wrong(line).contains("user add NAME --owner"), "{line}");
    }
    assert!(wrong("--memory --owner").contains("--owner needs a value"));
}

/// Verifies: [DESIGN] RULES.md D1449. `--password-file FILE` names the
/// file a password is read from, not read yet. It is `--owner`'s, of a
/// database kept nowhere or in a directory, or that of `user add` or
/// `user password`. It is refused, saying why, where no password is read,
/// alone, with another user command, or with `rekey`. MC/DC of the
/// refusal is the file named or not (`--dir /db` against `--dir /db
/// --password-file f`), with no owner and no command taking a password;
/// then the owner named alone (`--owner ann`), and a command taking one
/// alone (`user add`), each against `user list`.
#[test]
fn a_password_file_is_named_where_a_password_is_read() {
    let given = [
        "--dir /db --owner ann --password-file f",
        "--memory --owner ann --password-file f",
        "--dir /db --password-file f user add ann --owner",
    ];
    for line in given.into_iter().chain([
        "--dir /db --password-file f user password ann",
        "--dir /db --password-file f user recover",
        "--dir /db user list",
    ]) {
        assert!(parse(&args(line)).is_ok(), "{line}");
    }
    let wrong = |line: &str| parse(&args(line)).unwrap_err();
    for line in [
        "--dir /db --password-file f",
        "--dir /db --password-file f user list",
        "--dir /db --password-file f user drop ann",
        "--dir /db --password-file f rekey",
        "--dir /db --password-file f alone",
    ] {
        assert_eq!(wrong(line), "--password-file gives the password of --owner, user add, user password or user recover", "{line}");
    }
}

/// Verifies: [DESIGN] RULES.md D43. `user` and the words after it are a
/// user command, on the database named before. Each command comes with its
/// name, the owner asked for or not. \[DESIGN\] RULES.md D2484. `add NAME
/// --monitor` adds and grants MONITOR, reading a password, and `grant NAME
/// ROLE` grants alone, reading none.
#[test]
fn user_commands_are_read_after_the_database() {
    let Command::User(config, command) = parse(&args("--dir /db --set SERVER.PASSWORD_ITERATIONS=10000 user add ann --owner")).unwrap()
    else {
        panic!("a user command")
    };
    assert_eq!((config.store, config.settings.len()), (Store::Dir(PathBuf::from("/db")), 1));
    assert_eq!(command, UserCommand::Add { name: "ann".into(), owner: true });
    let read = |line: &str| parse_user(&args(line));
    assert_eq!(read("add bob"), Ok(UserCommand::Add { name: "bob".into(), owner: false }));
    assert_eq!(read("password bob"), Ok(UserCommand::Password { name: "bob".into() }));
    assert_eq!(read("drop bob"), Ok(UserCommand::Drop { name: "bob".into() }));
    assert_eq!(read("owner bob"), Ok(UserCommand::Owner { name: "bob".into() }));
    assert_eq!(read("list"), Ok(UserCommand::List));
    assert_eq!(read("add bob --monitor"), Ok(UserCommand::Grant { name: "bob".into(), role: "MONITOR".into(), added: true }));
    assert_eq!(read("grant bob backup"), Ok(UserCommand::Grant { name: "bob".into(), role: "backup".into(), added: false }));
    assert!(UserCommand::Grant { name: "bob".into(), role: "MONITOR".into(), added: true }.takes_password());
    assert!(!UserCommand::Grant { name: "bob".into(), role: "MONITOR".into(), added: false }.takes_password());
    for wrong in ["", "add", "add a b", "remove bob", "list all", "add bob --admin", "grant bob", "add bob --owner --monitor"] {
        assert!(read(wrong).unwrap_err().contains("user takes"), "{wrong}");
    }
}

/// Verifies: [DESIGN] RULES.md D42, D43. Each option that takes a value
/// is refused without it, saying so. A user command whose words are
/// wrong is refused after the database is named, as is `rekey` given a
/// word.
#[test]
fn options_without_their_values_are_refused() {
    let wrong = |line: &str| parse(&args(line)).unwrap_err();
    for option in ["--set", "--log", "--keys", "--checksum-key", "--owner", "--config", "--password-file"] {
        assert_eq!(wrong(&format!("--memory {option}")), format!("{option} needs a value"), "{option}");
    }
    assert!(wrong("--dir /db user remove bob").contains("user takes"));
    assert_eq!(wrong("--dir /db rekey now"), "rekey takes nothing, not now");
}

/// Verifies: [DESIGN] RULES.md D42, D164. `--restore` takes `--until-lsn`
/// with a position and `--backup` with an id, and `--verify-backup` a
/// `--backup`. A position that is no number, a timestamp that is none,
/// or an option without its value is refused, saying why.
#[test]
fn backup_options_are_read_or_refused() {
    let Command::Backup(_, restore) = parse(&args("--dir /db --restore /b --backup 7 --until-lsn 42")).unwrap() else {
        panic!("a restore")
    };
    let wanted =
        BackupCommand::Restore { location: "/b".into(), backup: "7".into(), archive: None, target: RecoveryTarget::Position(Lsn(42)) };
    assert_eq!(restore, wanted);
    let Command::Backup(_, verify) = parse(&args("--verify-backup /b --backup 3")).unwrap() else { panic!("a verify") };
    assert_eq!(verify, BackupCommand::Verify { location: "/b".into(), backup: "3".into() });
    let wrong = |line: &str| parse(&args(line)).unwrap_err();
    assert_eq!(wrong("--dir /db --restore /b --until-lsn x"), "--until-lsn takes a position, not x");
    assert!(wrong("--dir /db --restore /b --archive /a --until-time noon").starts_with("--until-time takes a timestamp"));
    assert_eq!(wrong("--dir /db --restore /b --backup"), "--backup needs a value");
}

/// The owner_changed events a database told.
#[derive(Clone, Default)]
struct Owners(Arc<Mutex<Vec<String>>>);

impl turborel::diagnostics::Diagnostics for Owners {
    fn event(&self, event: &turborel::diagnostics::Event) {
        if let turborel::diagnostics::Event::OwnerChanged { name } = event {
            self.0.lock().unwrap().push(name.clone());
        }
    }
}

/// Verifies: [DESIGN] RULES.md D40, D43. `--owner NAME` makes NAME the
/// first user and owner of a database with none, and the owner_changed
/// event is told once, as the user is created. A second user added as
/// the owner is told once more.
/// Regression test (R-TEST-7): the owner was made twice, by creating the
/// first user and then setting it the owner, and the event told twice.
#[test]
fn the_owner_made_is_told_once() {
    let db = Database::new();
    settings::declare(&db).unwrap();
    db.set_setting(settings::PASSWORD_ITERATIONS, &Value::Exact(Decimal::new(10_000, 0))).unwrap();
    let owners = Owners::default();
    db.set_diagnostics(Box::new(owners.clone())).unwrap();
    users::make_owner(&db, &Owner { name: "ann".into(), password: Some("ann's".into()) }).unwrap();
    assert_eq!(db.owner().unwrap().as_deref(), Some("ANN"));
    assert_eq!(*owners.0.lock().unwrap(), ["ANN"], "told once");
    users::make_owner(&db, &Owner { name: "bob".into(), password: Some("bob's".into()) }).unwrap();
    assert_eq!(db.owner().unwrap().as_deref(), Some("BOB"));
    assert_eq!(*owners.0.lock().unwrap(), ["ANN", "BOB"], "each told once");
}
