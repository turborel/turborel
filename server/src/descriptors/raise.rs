//! \[DESIGN\] The limit of open files a server takes as it starts, by
//! SERVER.OPEN_FILES_LIMIT (RULES.md D3708).
//!
//! A process inherits a soft limit of descriptors, commonly 1024 from a
//! shell, kept low for programs that wait on files by `select`, whose sets
//! hold descriptors below 1024 alone. Its hard limit, commonly far higher,
//! is what it may raise the soft one to without privilege. A server that
//! never calls `select` raises its soft limit to its hard one as it
//! starts, as the service manager's own guidance asks of such programs. So
//! by default, HARD, the server does that, on macOS no higher than
//! `kern.maxfilesperproc`, which the system holds a soft limit to. The
//! setting may instead ask for no limit, UNLIMITED, which the system
//! grants a privileged process where it allows, or a number, raising the
//! hard limit too if it is past it, which takes privilege, or lowering the
//! soft one. Or it may leave the limit as the process got it, KEEP.
//!
//! What the system refuses never stops the server. It takes the nearest
//! it may of what was asked, the hard limit as capped, and tells why as a
//! warning (`Event::OpenFiles`). What it took is told as information.
//! FILES.MAX_OPEN's default and the room for connections then follow the
//! limit it holds (`databases/descriptors.rs`).
//!
//! Windows has no such limit to raise. Its C runtime's `_setmaxstdio`
//! bounds the C library's streams alone, which neither the standard
//! library nor the server opens. Files and sockets are handles of the
//! system, bounded by the handle table of the process, about sixteen
//! million, far past any limit a server would set. So there the setting
//! changes nothing, a number or UNLIMITED told as a warning, and nothing is
//! sized of a limit.

use turborel::db::Database;
use turborel::diagnostics::{Event, OpenFilesLimit};
use turborel::settings::{Definition, Effect, Kind, SeenBy};
use turborel::value::Value;
use turborel_os::{Bound, OpenFiles};

/// The setting of the limit of open files the server takes as it starts.
pub const OPEN_FILES_LIMIT: &str = "SERVER.OPEN_FILES_LIMIT";
/// The word of `OPEN_FILES_LIMIT` that raises the soft limit to the hard
/// one, its default.
pub const HARD: &str = "HARD";
/// The word of `OPEN_FILES_LIMIT` that asks for no limit.
pub const UNLIMITED: &str = "UNLIMITED";
/// The word of `OPEN_FILES_LIMIT` that leaves the limit as it was.
pub const KEEP: &str = "KEEP";
/// The words of `OPEN_FILES_LIMIT`.
pub const OPEN_FILES_WORDS: &[&str] = &[HARD, UNLIMITED, KEEP];
/// \[DESIGN\] The greatest number `OPEN_FILES_LIMIT` takes, FILES.MAX_OPEN's
/// greatest, so every limit set can be shared out to the files.
const MOST: u32 = u32::MAX;

/// What `OPEN_FILES_LIMIT` asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    /// The hard limit, as capped.
    Hard,
    /// No limit.
    Unlimited,
    /// The limit as it was.
    Keep,
    /// This many.
    Fixed(u64),
}

impl Asked {
    /// What `value`, a value of the setting, asks. One that is no value of
    /// it, as of a database it was never declared on, asks the default.
    pub(crate) fn of(value: &Value) -> Asked {
        if let Value::Exact(d) = value {
            return u64::try_from(d.units).map_or(Asked::Hard, Asked::Fixed);
        }
        let word = if let Value::Char(word) = value { word.as_str() } else { HARD };
        if word == UNLIMITED {
            Asked::Unlimited
        } else if word == KEEP {
            Asked::Keep
        } else {
            Asked::Hard
        }
    }

    /// It in the setting's words.
    fn word(self) -> String {
        match self {
            Asked::Hard => HARD.to_owned(),
            Asked::Unlimited => UNLIMITED.to_owned(),
            Asked::Keep => KEEP.to_owned(),
            Asked::Fixed(n) => n.to_string(),
        }
    }
}

/// \[DESIGN\] The setting's definition (RULES.md D3708). Its least is room
/// for the descriptors the process keeps, a database's least files and
/// one connection, so the server set to it still serves.
pub fn definition(least: usize) -> Definition {
    Definition {
        name: OPEN_FILES_LIMIT.into(),
        kind: Kind::WordOrInteger { words: OPEN_FILES_WORDS, min: i128::try_from(least).unwrap_or(0), max: i128::from(MOST) },
        default: Value::Char(HARD.into()),
        per_session: false,
        node: false,
        effect: Effect::Start,
        doc: "The limit of open files the server takes as it starts. HARD raises it to the hard limit, UNLIMITED asks for none, \
              a number sets it, raising the hard limit if it is past it, and KEEP leaves it as the process got it. \
              What the system refuses is told, and the nearest it allows is taken."
            .into(),
        seen_by: SeenBy::Everyone,
    }
}

/// The greater of `a` and `b`, no limit the greatest.
fn greater(a: Bound, b: Bound) -> Bound {
    a.finite().zip(b.finite()).map_or(Bound::Unlimited, |(a, b)| Bound::Finite(a.max(b)))
}

/// The lesser of `a` and `b`, no limit the greatest.
fn lesser(a: Bound, b: Bound) -> Bound {
    a.finite().map_or(b, |x| Bound::Finite(b.finite().map_or(x, |y| x.min(y))))
}

/// \[DESIGN\] The limits to set for `asked`, of the limit `now` and the
/// system's bound of a soft limit `most`, in turn until one is taken. The
/// first is what was asked, the hard limit raised to it if it is past it.
/// The next, if it differs, is the nearest the system allows without
/// privilege, what was asked held to the hard limit as `most` caps it. A
/// limit as it is now is not set again.
pub(crate) fn tries(asked: Asked, now: OpenFiles, most: Option<u64>) -> Vec<OpenFiles> {
    let capped = most.map_or(now.hard, |m| lesser(now.hard, Bound::Finite(m)));
    let target = match asked {
        Asked::Keep => return Vec::new(),
        Asked::Hard => capped,
        Asked::Unlimited => Bound::Unlimited,
        Asked::Fixed(n) => Bound::Finite(n),
    };
    let first = OpenFiles { soft: target, hard: greater(now.hard, target) };
    let near = OpenFiles { soft: lesser(target, capped), hard: now.hard };
    let mut tries = vec![first];
    if near != first {
        tries.push(near);
    }
    tries.retain(|t| *t != now);
    tries
}

/// \[DESIGN\] Sets the limit `asked` of `now` by `set`, each of `tries` in
/// turn until one is taken. It gives the limit taken and, if what was
/// asked was refused, why.
pub(crate) fn taken(
    asked: Asked,
    (now, most): (OpenFiles, Option<u64>),
    mut set: impl FnMut(OpenFiles) -> std::io::Result<()>,
) -> (OpenFiles, Option<String>) {
    let mut refused: Option<String> = None;
    for limits in tries(asked, now, most) {
        match set(limits) {
            Ok(()) => return (limits, refused),
            Err(e) => {
                refused.get_or_insert_with(|| format!("the system refused {}: {e}", asked.word()));
            }
        }
    }
    (now, refused)
}

/// \[DESIGN\] Takes the limit of open files `db`'s OPEN_FILES_LIMIT asks,
/// as the server starts, and tells what it took (RULES.md D3708). It gives
/// the soft limit the process then holds, `usize::MAX` for none, or none
/// where the system tells no limit.
pub fn take_limit(db: &Database) -> Option<usize> {
    let asked = Asked::of(&db.setting(OPEN_FILES_LIMIT).unwrap_or(Value::Null));
    let Ok(now) = turborel_os::open_files() else {
        if matches!(asked, Asked::Unlimited | Asked::Fixed(_)) {
            let refused = Some("the system has no limit of open files to set".to_owned());
            db.tell(&Event::OpenFiles(OpenFilesLimit { asked: asked.word(), soft: None, hard: None, refused }));
        }
        return None;
    };
    let (held, refused) = taken(asked, (now, turborel_os::most_open_files()), turborel_os::set_open_files);
    db.tell(&Event::OpenFiles(OpenFilesLimit { asked: asked.word(), soft: held.soft.finite(), hard: held.hard.finite(), refused }));
    Some(held.soft.finite().map_or(usize::MAX, |n| usize::try_from(n).unwrap_or(usize::MAX)))
}

// Unit tests of the limits tried (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
