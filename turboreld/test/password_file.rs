//! A database kept in a directory given its owner as the server first
//! starts, and passwords read from a file, as an orchestrator mounts a
//! secret: `--owner NAME --password-file FILE` (RULES.md D1449).

use std::io::Cursor;
use std::path::{Path, PathBuf};

#[cfg(any(unix, windows))]
use turborel_client::connection::{self, Password};
use turborel_test_support::Scratch;
#[cfg(any(unix, windows))]
use turborel_test_support::client::state;
use turboreld::{Command, Config, UserCommand, parse};

/// The password of the first file, a line within it and its line end.
const ANN: &str = "pw-of-ann\nsecond line";

/// The configuration of the command line `words`.
fn config(words: &[String]) -> Config {
    match parse(words).unwrap() {
        Command::Serve(config) | Command::User(config, _) => config,
        Command::Help
        | Command::Version
        | Command::Reseal(..)
        | Command::Rekey(..)
        | Command::DiscardJournal(..)
        | Command::Alone(..)
        | Command::Backup(..)
        | Command::Tls(..) => {
            panic!("no server")
        }
    }
}

/// The words of `line`, split at spaces.
fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

/// Writes `contents` to `path`, its owner alone reading it on Unix.
fn secret(path: &Path, contents: &[u8]) -> PathBuf {
    std::fs::write(path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path.to_path_buf()
}

/// The command line of a server of the database in `dir`, at the local
/// socket `socket` alone, its log appended to `log`, `owner` and its file
/// given.
fn served(dir: &Path, (socket, log): (&Path, &Path), (owner, file): (&str, &Path)) -> Vec<String> {
    let mut line = words("--set SERVER.HOST= --set SERVER.PASSWORD_ITERATIONS=10000");
    line.extend(["--dir".into(), dir.display().to_string(), "--log".into(), log.display().to_string()]);
    line.extend(["--set".into(), format!("SERVER.SOCKET={}", socket.display())]);
    line.extend(["--owner".into(), owner.into(), "--password-file".into(), file.display().to_string()]);
    line
}

/// Serves `line` until a client of `socket` has done `work`, the owner's
/// password read as the program reads it, with nothing on standard input.
#[cfg(any(unix, windows))]
fn serving(line: &[String], socket: &Path, work: impl FnOnce(&Path)) {
    let mut config = config(line);
    turboreld::read_owner_password(&mut config, &mut Cursor::new(&b""[..])).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        turboreld::run(&config, |_| tell.send(()).unwrap(), (async { drop(stopped.await) }, std::future::pending()))
    });
    assert!(told.recv().is_ok(), "it stopped before it listened: {:?}", thread.join().unwrap());
    work(socket);
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// Verifies: [DESIGN] RULES.md D1449, D43: `--dir PATH --owner NAME
/// --password-file FILE` makes NAME the first user and owner of the
/// database the run creates, its password the whole file but its last
/// line end, and NAME proves itself by it. Started again over that
/// database with another owner and file, as a pod restarted, the server
/// serves, changes nothing and logs one line saying so, `owner_kept`;
/// the first owner still owns it and the second is no user. No log line
/// holds a password.
#[cfg(any(unix, windows))]
#[test]
fn a_directory_is_given_its_owner_as_it_is_created() {
    let scratch = Scratch::new("turboreld-owner-file");
    let (dir, socket, log) = (scratch.path("db"), scratch.socket("s"), scratch.path("log"));
    let ann = secret(&scratch.path("ann"), format!("{ANN}\n").as_bytes());
    let bob = secret(&scratch.path("bob"), b"pw-of-bob");
    serving(&served(&dir, (&socket, &log), ("ann", &ann)), &socket, |socket| {
        let c = connection::connect_local(socket, "ann", &mut Password(ANN.into())).unwrap();
        assert_eq!(c.authorization(), "ANN");
        c.terminate().unwrap();
        let refused = connection::connect_local(socket, "ann", &mut Password(format!("{ANN}\n"))).err().unwrap();
        assert_eq!(state(&refused).0, "28000", "the line end is no part of the password");
    });
    serving(&served(&dir, (&socket, &log), ("bob", &bob)), &socket, |socket| {
        let c = connection::connect_local(socket, "ann", &mut Password(ANN.into())).unwrap();
        c.terminate().unwrap();
        let refused = connection::connect_local(socket, "bob", &mut Password("pw-of-bob".into())).err().unwrap();
        assert_eq!(state(&refused).0, "28000", "no user BOB");
    });
    let told = std::fs::read_to_string(&log).unwrap();
    let kept: Vec<&str> = told.lines().filter(|l| l.contains(r#""event":"owner_kept""#)).collect();
    assert_eq!(kept.len(), 1, "{told}");
    assert!(kept[0].contains(r#""name":"bob","owner":"ANN""#), "{}", kept[0]);
    assert!(told.contains(r#""event":"owner_changed","name":"ANN""#), "{told}");
    assert!(!told.contains(r#""name":"BOB""#), "no user BOB made: {told}");
    assert!(!told.contains("pw-of"), "{told}");
    let mut listed = Vec::new();
    let mut list = words("--set SERVER.PASSWORD_ITERATIONS=10000");
    list.extend(["--dir".into(), dir.display().to_string()]);
    turboreld::run_user(&config(&list), &UserCommand::List, (&mut Cursor::new(&b""[..]), &mut listed)).unwrap();
    assert_eq!(String::from_utf8(listed).unwrap(), "ANN (owner)\n");
}

/// Runs the user command `user` on the database in `dir`, the password,
/// where it takes one, read from `file`, standard input empty.
fn user(dir: &Path, file: &Path, user: &str) -> Result<String, String> {
    let mut line = words("--set SERVER.PASSWORD_ITERATIONS=10000");
    line.extend(["--dir".into(), dir.display().to_string(), "--password-file".into(), file.display().to_string(), "user".into()]);
    line.extend(words(user));
    let Command::User(config, command) = parse(&line)? else { panic!("a user command") };
    let mut out = Vec::new();
    turboreld::run_user(&config, &command, (&mut Cursor::new(&b""[..]), &mut out))?;
    Ok(String::from_utf8(out).unwrap())
}

/// Verifies: [DESIGN] RULES.md D1449, D43: `--password-file FILE` gives
/// `user add` and `user password` their password, nothing read from
/// standard input: a user added, the owner, is given the file's
/// password, then the new one `user password` reads, its line end
/// `\r\n` dropped; it proves itself by that, and no longer by the first.
#[cfg(any(unix, windows))]
#[test]
fn a_password_file_gives_the_user_commands_their_password() {
    let scratch = Scratch::new("turboreld-user-file");
    let (dir, socket) = (scratch.path("db"), scratch.socket("s"));
    let first = secret(&scratch.path("first"), b"pw-first\n");
    let second = secret(&scratch.path("second"), b"pw-second\r\n");
    assert_eq!(user(&dir, &first, "add ann --owner").unwrap(), "user ANN added, the owner\n");
    assert_eq!(user(&dir, &second, "password ann").unwrap(), "user ANN has a new password\n");
    let mut line = words("--set SERVER.HOST=");
    line.extend(["--dir".into(), dir.display().to_string(), "--set".into(), format!("SERVER.SOCKET={}", socket.display())]);
    let config = config(&line);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (tell, told) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        turboreld::run(&config, |_| tell.send(()).unwrap(), (async { drop(stopped.await) }, std::future::pending()))
    });
    told.recv().unwrap();
    let c = connection::connect_local(&socket, "ann", &mut Password("pw-second".into())).unwrap();
    c.terminate().unwrap();
    let refused = connection::connect_local(&socket, "ann", &mut Password("pw-first".into())).err().unwrap();
    assert_eq!(state(&refused).0, "28000", "the first password no longer");
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// Verifies: [DESIGN] RULES.md D1449: a password file is refused, saying
/// why and never what it holds: one not there,
/// one empty or of a line end alone, one not UTF-8, and on Unix one others
/// may read; for `--owner` as for a user command.
#[test]
fn a_password_file_is_refused_saying_why() {
    let scratch = Scratch::new("turboreld-bad-file");
    let dir = scratch.path("db");
    let refused = |file: &Path, why: &str| {
        let failed = user(&dir, file, "add ann").unwrap_err();
        assert!(failed.contains(why) && failed.contains(&file.display().to_string()), "{failed}");
        assert!(!failed.contains("pw-"), "{failed}");
        let mut owner = config(&served(&dir, (&scratch.path("s"), &scratch.path("log")), ("ann", file)));
        let failed = turboreld::read_owner_password(&mut owner, &mut Cursor::new(&b"pw-typed\n"[..])).unwrap_err();
        assert!(failed.contains(why) && !failed.contains("pw-"), "{failed}");
    };
    refused(&scratch.path("none"), "cannot read the password file");
    refused(&secret(&scratch.path("empty"), b""), "holds no password");
    refused(&secret(&scratch.path("end"), b"\n"), "holds no password");
    refused(&secret(&scratch.path("bytes"), b"pw-\xff\xfe"), "is not UTF-8");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let open = secret(&scratch.path("open"), b"pw-open");
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o604)).unwrap();
        refused(&open, "others may read");
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(user(&dir, &open, "add ann").unwrap(), "user ANN added\n", "its group may read it");
    }
}
