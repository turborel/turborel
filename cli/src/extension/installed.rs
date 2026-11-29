//! \[EXTENSION\] What the plug-in directories hold (RULES.md D171, D262).
//! Each package is at `<directory>/<name>/<version>/`. The lock of the
//! first is `turborel-extensions.lock`.

use std::path::{Path, PathBuf};

use turborel::plugin::MANIFEST_FILE;
use turborel::plugin::manifest::Manifest;
use turborel::plugin::package::License;
use turborel::plugin::package::install::{Installed, installed_how};
use turborel::plugin::package::lock::{LOCK_FILE, Lock};
use turborel::plugin::package::semver::{Range, Version};

use super::Context;

/// A package installed.
#[derive(Debug, Clone)]
pub(super) struct Present {
    /// Its name.
    pub(super) name: String,
    /// Its version.
    pub(super) version: Version,
    /// Its directory.
    pub(super) dir: PathBuf,
    /// Its manifest.
    pub(super) manifest: Manifest,
    /// How it was installed.
    pub(super) how: Installed,
}

impl Present {
    /// What it requires.
    ///
    /// # Errors
    ///
    /// A requirement whose range does not parse. It is refused, not passed
    /// over, so no package is taken for unneeded that this one requires.
    pub(super) fn requires(&self) -> Result<Vec<(String, Range)>, String> {
        let range = |(n, r): &(String, String)| {
            let why = |e| format!("{} {} requires {n} {r}, which is no range: {e}", self.name, self.version);
            Range::parse(r).map(|range| (n.clone(), range)).map_err(why)
        };
        self.manifest.requires.iter().map(range).collect()
    }
}

/// The lock file of `cx`.
fn lock_file(cx: &Context) -> Result<PathBuf, String> {
    Ok(cx.home()?.join(LOCK_FILE))
}

/// The lock of `cx`, empty if it has none yet.
pub(super) fn read_lock(cx: &Context) -> Result<Lock, String> {
    let file = lock_file(cx)?;
    match std::fs::read_to_string(&file) {
        Ok(text) => Lock::parse(&text).map_err(|e| format!("{}: {e}", file.display())),
        Err(_) => Ok(Lock::default()),
    }
}

/// Writes `lock` as `cx`'s.
pub(super) fn write_lock(cx: &Context, lock: &Lock) -> Result<(), String> {
    let file = lock_file(cx)?;
    std::fs::write(&file, lock.write()).map_err(|e| format!("cannot write {}: {e}", file.display()))
}

/// Every package installed in the directories of `cx`, by name then
/// version.
pub(super) fn all(cx: &Context) -> Result<Vec<Present>, String> {
    let mut found = Vec::new();
    for root in cx.dirs().paths() {
        let Ok(entries) = std::fs::read_dir(root) else { continue };
        for entry in entries.flatten() {
            let package = entry.file_name().to_string_lossy().into_owned();
            if package.starts_with('.') || !entry.path().is_dir() {
                continue;
            }
            let Ok(versions) = std::fs::read_dir(entry.path()) else { continue };
            for version in versions.flatten() {
                if let Some(p) = present(&package, &version.path(), &version.file_name().to_string_lossy())? {
                    found.push(p);
                }
            }
        }
    }
    found.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    Ok(found)
}

/// The package in `dir`, of `name` and `written` version, if it is one.
fn present(name: &str, dir: &Path, written: &str) -> Result<Option<Present>, String> {
    let Ok(version) = Version::parse(written) else { return Ok(None) };
    let Ok(text) = std::fs::read_to_string(dir.join(MANIFEST_FILE)) else { return Ok(None) };
    let manifest = Manifest::parse(&text).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(Some(Present { name: name.to_owned(), version, dir: dir.to_path_buf(), manifest, how: installed_how(dir) }))
}

/// What the package in `dir` declares of its license.
///
/// # Errors
///
/// Its manifest cannot be read, or is malformed.
pub(super) fn license_of(dir: &Path) -> Result<License, String> {
    let file = dir.join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    Manifest::parse(&text).map(|m| License::of(&m)).map_err(|e| format!("{}: {e}", dir.display()))
}

/// The package `name` of `version` installed, if it is.
pub(super) fn find(cx: &Context, name: &str, version: &Version) -> Result<Option<Present>, String> {
    Ok(all(cx)?.into_iter().find(|p| p.name == name && p.version == *version))
}
