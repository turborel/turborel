//! \[DESIGN\] Whether a statement of backups may name a location, as the
//! node's BACKUP.TARGETS allows (RULES.md D3050, D3051). The setting lists
//! locations, or prefixes of locations, separated by `TARGET_SEPARATOR`.
//! While it lists none, every location is allowed. ARCHIVE.TARGET is always
//! allowed, as though listed.
//!
//! A location is compared as the providers open it. Its scheme is the one
//! `scheme_of` finds, or `dir` if it names none, so a bare path and
//! `dir:PATH` are one location, and it is compared whole, never as a
//! prefix of another scheme. A directory's path is made absolute, and the
//! deepest part of it that is there has its links followed. The rest, not
//! there yet, holds no link, and is kept as written. A listed directory is
//! resolved alike, and holds the paths at or below it, step by step, so a
//! link inside it to a directory outside leads outside and is refused. Any
//! other scheme's rest is compared as text, at or below the listed rest, a
//! step being parted by `/` or `\`. A location with a `..` step is refused
//! whatever it names, as its target may take the step anywhere. Nothing is
//! made or written to compare, so a refusal leaves no trace.

use std::path::{Path, PathBuf};

use super::{DIR_SCHEME, after_scheme, scheme_of};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::settings::TARGET_SEPARATOR;

/// What parts the steps of a location's rest, a path's on any system and
/// a scheme's.
const STEPS: [char; 2] = ['/', '\\'];

/// The step to the one above, which no location allowed takes.
const UP: &str = "..";

/// A location as it is compared, its scheme in lower case, a directory's
/// if it names none, and what follows the scheme.
struct Place<'a> {
    scheme: String,
    rest: &'a str,
}

impl<'a> Place<'a> {
    /// The place `location` names.
    fn of(location: &'a str) -> Place<'a> {
        Place { scheme: scheme_of(location).unwrap_or(DIR_SCHEME).to_ascii_lowercase(), rest: after_scheme(location) }
    }

    /// Whether it is a directory's, compared by its path resolved.
    fn is_directory(&self) -> bool {
        self.scheme == DIR_SCHEME
    }
}

/// \[DESIGN\] Refuses `location`, named by a statement of backups, unless
/// `listed`, the node's BACKUP.TARGETS, lists none, or it or `archive`,
/// ARCHIVE.TARGET, holds it, as the module says (RULES.md D3050, D3051).
///
/// # Errors
///
/// SQLCODE -104, SQLSTATE 42T02, if a location is listed and none holds
/// it, it takes a `..` step, or its directory cannot be resolved.
pub fn allowed(listed: &str, archive: &str, location: &str) -> Result<()> {
    let entries: Vec<&str> = listed.split(TARGET_SEPARATOR).map(str::trim).filter(|e| !e.is_empty()).collect();
    if entries.is_empty() {
        return Ok(());
    }
    let place = Place::of(location);
    if place.rest.split(STEPS).any(|step| step == UP) {
        let why = format!("RULES.md D3051: the backup target {location} takes a '..' step, refused while BACKUP.TARGETS lists any");
        return Err(refused(&why));
    }
    let found = if place.is_directory() {
        let why = format!("RULES.md D3051: the backup target {location} cannot be resolved as a directory to compare with BACKUP.TARGETS");
        Some(resolved(Path::new(place.rest)).ok_or_else(|| refused(&why))?)
    } else {
        None
    };
    let archive = Some(archive.trim()).filter(|a| !a.is_empty());
    if entries.into_iter().chain(archive).any(|entry| holds(&Place::of(entry), &place, found.as_deref())) {
        return Ok(());
    }
    Err(refused(&format!("RULES.md D3050: the backup target {location} is under none of the node's BACKUP.TARGETS, nor ARCHIVE.TARGET")))
}

/// Whether `entry`, listed, holds `place`, of the same scheme. Of a
/// directory, `found` is its path resolved, held at or below the entry's
/// resolved alike. Of another scheme, its rest is held at or below the
/// entry's.
fn holds(entry: &Place<'_>, place: &Place<'_>, found: Option<&Path>) -> bool {
    if entry.scheme != place.scheme {
        return false;
    }
    match found {
        Some(path) => resolved(Path::new(entry.rest)).is_some_and(|prefix| path.starts_with(prefix)),
        None => under(entry.rest, place.rest),
    }
}

/// Whether the rest `rest` is `prefix` or below it, the text after the
/// prefix beginning a step. A prefix that is empty, or ends a step, holds
/// whatever follows it.
fn under(prefix: &str, rest: &str) -> bool {
    let ends_a_step = |p: &str| p.is_empty() || p.ends_with(STEPS);
    rest.strip_prefix(prefix).is_some_and(|after| ends_a_step(prefix) || after.is_empty() || after.starts_with(STEPS))
}

/// `path` made absolute, the deepest part of it that is there with its
/// links followed, and the rest as written, which is not there and so
/// holds no link. None if it cannot be made absolute, or the part there
/// cannot be followed, as a link to nothing cannot.
fn resolved(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let there = absolute.ancestors().find(|a| a.symlink_metadata().is_ok())?;
    let mut found = std::fs::canonicalize(there).ok()?;
    found.push(absolute.strip_prefix(there).ok()?);
    Some(found)
}

/// The refusal `why`, SQLSTATE 42T02 (RULES.md D3052).
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Privilege, format!("[EXTENSION] {why}")).with_state(SqlState::TARGET_NOT_ALLOWED)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of its own for test `name`, made empty.
    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("turborel-allowed-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// The text of `path`.
    fn text(path: &Path) -> String {
        path.display().to_string()
    }

    /// Whether `location` is allowed by `listed`, with no ARCHIVE.TARGET.
    fn may(listed: &str, location: &str) -> bool {
        allowed(listed, "", location).is_ok()
    }

    /// Verifies: [DESIGN] RULES.md D3050, D3051. An empty list, or one of
    /// separators and spaces alone, allows every location. A listed
    /// directory, as a bare path or `dir:`, holds itself and each path
    /// below it, made or not, by either spelling, and not a directory
    /// beside it whose name it begins, nor its parent. A refusal is
    /// SQLCODE -104, SQLSTATE 42T02, and makes nothing.
    #[test]
    fn a_listed_directory_holds_what_is_below_it() {
        let root = scratch("dir");
        let (kept, beside) = (root.join("kept"), root.join("kept-more"));
        std::fs::create_dir_all(&kept).unwrap();
        assert!(may("", "dir:/anywhere") && may(" ; ;", "memory:any"), "none listed");
        let listed = format!(" ; dir:{} ;", text(&kept));
        assert!(may(&listed, &text(&kept)) && may(&listed, &format!("dir:{}", text(&kept.join("nightly").join("a")))));
        assert!(may(&text(&kept), &format!("dir:{}", text(&kept.join("b")))), "listed bare");
        let refusal = allowed(&listed, "", &text(&beside)).unwrap_err();
        assert_eq!((refusal.code, refusal.sqlstate()), (Code::Privilege, SqlState::TARGET_NOT_ALLOWED));
        assert!(!may(&listed, &text(&root)), "its parent");
        assert!(!beside.exists(), "nothing made");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Verifies: [DESIGN] RULES.md D3051. A location that takes a `..`
    /// step is refused, of a directory or another scheme, by `/` or `\`,
    /// though it would land below a listed prefix. A directory of a link
    /// inside the listed one to a directory outside is refused, and a link
    /// to one inside is allowed. A link to nothing cannot be resolved and
    /// is refused.
    #[cfg(unix)]
    #[test]
    fn a_location_never_climbs_out_of_its_prefix() {
        let root = scratch("climb");
        let (kept, outside) = (root.join("kept"), root.join("outside"));
        std::fs::create_dir_all(kept.join("inner")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let listed = text(&kept);
        assert!(!may(&listed, &format!("{listed}/../outside")) && !may(&listed, &format!("{listed}/inner/../inner")));
        assert!(!may("memory:a", "memory:a/../b") && !may("memory:a", "memory:a\\..\\b"));
        std::os::unix::fs::symlink(&outside, kept.join("out")).unwrap();
        std::os::unix::fs::symlink(kept.join("inner"), kept.join("in")).unwrap();
        std::os::unix::fs::symlink(root.join("nothing"), kept.join("dangling")).unwrap();
        assert!(!may(&listed, &text(&kept.join("out"))) && !may(&listed, &text(&kept.join("out").join("new"))), "out by a link");
        assert!(may(&listed, &text(&kept.join("in").join("new"))), "a link within");
        assert!(!may(&listed, &text(&kept.join("dangling"))), "a link to nothing");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Verifies: [DESIGN] RULES.md D3050. A scheme is compared whole, in
    /// any case as the providers take it, so a listed directory allows no
    /// other scheme and a listed scheme no scheme it begins. Its rest is
    /// held at or below the listed rest, by steps. MC/DC of `under` over
    /// (the prefix ends a step, nothing follows it, what follows begins a
    /// step), each alone making it hold: `memory:` holds `memory:x`,
    /// `memory:a` holds `memory:a`, `memory:a` holds `memory:a/b`, and
    /// `memory:a` holds no `memory:ab`, where none is true.
    #[test]
    fn a_scheme_is_compared_whole_and_its_rest_by_steps() {
        assert!(!may("dir:/kept", "memory:kept") && !may("memory:a", "memoryx:a") && !may("memory:a", "dir:/a"));
        assert!(may("MEMORY:a", "memory:a/b") && may("memory:a", "Memory:a"), "a scheme in any case");
        assert!(may("memory:", "memory:x") && may("memory:a/", "memory:a/b"), "the prefix ends a step");
        assert!(may("memory:a", "memory:a"), "nothing follows");
        assert!(may("memory:a", "memory:a/b") && may("memory:a", "memory:a\\b"), "a step follows");
        assert!(!may("memory:a", "memory:ab") && !may("memory:a/b", "memory:a"), "none");
    }

    /// Verifies: [DESIGN] RULES.md D3050. ARCHIVE.TARGET is allowed, and
    /// what is below it, as though listed, and only while a list is given.
    /// An empty ARCHIVE.TARGET allows nothing more.
    #[test]
    fn the_archive_target_is_always_allowed() {
        assert!(allowed("memory:kept", "memory:archive", "memory:archive").is_ok());
        assert!(allowed("memory:kept", " memory:archive ", "memory:archive/more").is_ok());
        assert!(allowed("memory:kept", "", "memory:archive").is_err() && allowed("memory:kept", " ", "memory:x").is_err());
    }
}
