//! \[DESIGN\] `--password-file FILE` (RULES.md D1449): a password read
//! from a file, as an orchestrator mounts a secret, for `--owner` and the
//! user commands `user add` and `user password`, where no one is there
//! to type it.
//!
//! The whole file is the password, but for one line end at its close,
//! `\n` or `\r\n`, which an editor or `echo` leaves; a line end within it
//! is the password's own. A file empty but for that is refused, as an
//! empty password typed is. On Unix, a file others may read is refused,
//! as it shows the password to every account of the machine; its group
//! may, as a secret mounted for a group is. No message ever holds what
//! the file holds.

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// The permission of others to read a file, of its Unix mode.
#[cfg(unix)]
const OTHERS_READ: u32 = 0o004;

/// The password the file at `path` holds: all of it, but for one line
/// end at its close.
///
/// # Errors
///
/// What is wrong, for the operator, never the password: the file cannot
/// be read, others may read it (Unix), it is not UTF-8, or it holds no
/// password.
pub(crate) fn read(path: &Path) -> Result<String, String> {
    let shown = path.display();
    let unread = |e: std::io::Error| format!("cannot read the password file {shown}: {e}");
    let mut file = File::open(path).map_err(unread)?;
    // Of the file opened, so the mode checked is that of what is read.
    private(&file, path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(unread)?;
    // The error would hold the bytes: only that it is not UTF-8 is said.
    let text = String::from_utf8(bytes).map_err(|_| format!("the password file {shown} is not UTF-8"))?;
    let password = without_line_end(&text);
    if password.is_empty() {
        return Err(format!("the password file {shown} holds no password: a password is not empty"));
    }
    Ok(password.to_owned())
}

/// `text` without one line end at its close, `\n` or `\r\n`, if it has
/// one.
fn without_line_end(text: &str) -> &str {
    text.strip_suffix('\n').map_or(text, |line| line.strip_suffix('\r').unwrap_or(line))
}

/// Refuses `file`, opened from `path`, if others may read it.
#[cfg(unix)]
fn private(file: &File, path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let shown = path.display();
    let mode = file.metadata().map_err(|e| format!("cannot read the password file {shown}: {e}"))?.permissions().mode();
    if mode & OTHERS_READ != 0 {
        return Err(format!("the password file {shown} is one others may read: let its owner alone read it, as chmod 600 does"));
    }
    Ok(())
}

/// Off Unix, a file's mode does not say who may read it.
#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "fails as on Unix, where others may read the file")]
fn private(_: &File, _: &Path) -> Result<(), String> {
    Ok(())
}
