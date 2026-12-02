//! \[DESIGN\] A whole space moved or removed (RULES.md D1530), as a
//! restore moves the directory it staged into place and drops one cut
//! short (RULES.md D162). Objects are never renamed, so a move puts each
//! object again under the new name, its tree's origins renamed with it,
//! the manifests last, and then removes the old. A move cut short leaves
//! the old space whole, and objects of the new one no manifest names,
//! which the next move puts over or finds there. A space with copies, or
//! that is one, is not moved, as its copies or parent name it.

use std::path::Path;
use std::sync::Arc;

use super::frame::{Framed, frame, unframe};
use super::keys::{self, DESCRIPTOR, MANIFESTS, Origin};
use super::manifest::{Leaves, Manifest};
use super::nodes::{decode_node, encode_node};
use super::space::{failed, newest};
use super::tree::{Ref, Refs, decode_refs, encode_refs};
use super::{Shared, get, get_if, list, put_new};
use crate::error::Result;
use crate::sync::lock;

/// Removes every object of space `name`, not those of a space within its
/// directory. A mark is put first and removed last, so a removal cut short
/// leaves a space no opener takes, which a removal run again finishes.
///
/// # Errors
///
/// SQLCODE -915 if one cannot be listed, put or removed.
pub(crate) fn remove_space(shared: &Shared, name: &str) -> Result<()> {
    let mark = keys::marked(name, keys::DROPPING);
    put_new(shared, &mark, &[])?;
    let prefix = format!("{name}/");
    for object in list(shared, &prefix)? {
        let own = object.strip_prefix(&prefix).is_some_and(|rest| rest.starts_with('-'));
        if own && object != mark {
            shared.store.remove(&object)?;
        }
    }
    shared.store.remove(&mark)
}

/// Removes the spaces at or within directory `path`, outside every space
/// open.
///
/// # Errors
///
/// SQLCODE -915 if the space has copies, or an object cannot be removed.
pub(crate) fn remove_spaces(shared: &Shared, path: &Path) -> Result<()> {
    let name = keys::space_name(path);
    if newest(shared, &name)?.is_some_and(|m| !m.pins.is_empty()) {
        return Err(failed("remove", path, "RULES.md D1541: copies branched from it, dropped first"));
    }
    remove_space(shared, &name)
}

/// `refs`, their origins in space `from` renamed to `to`.
fn renamed(refs: &[Option<Ref>], (from, to): (&str, &str)) -> Refs {
    refs.iter().map(|r| r.as_ref().map(|r| renamed_ref(r, (from, to)))).collect()
}

/// `r`, its origin renamed if in space `from`.
fn renamed_ref(r: &Ref, (from, to): (&str, &str)) -> Ref {
    if r.origin.space != from {
        return r.clone();
    }
    Ref { origin: Arc::new(Origin { space: to.to_owned(), file: r.origin.file }), ver: r.ver }
}

/// Object `name`'s `bytes`, its origins renamed, as the new space keeps it.
fn moved_bytes(name: &str, rest: &str, bytes: Vec<u8>, spaces: (&str, &str)) -> Result<Vec<u8>> {
    let tree =
        |kind: Framed| -> Result<Vec<u8>> { Ok(frame(kind, &encode_refs(&renamed(&decode_refs(unframe(kind, name, &bytes)?)?, spaces)))) };
    if rest.starts_with("/-l/") {
        return tree(Framed::Leaf);
    }
    if rest.starts_with("/-t/") {
        // A root or a node keeps its level (`nodes.rs`).
        let (level, refs) = decode_node(unframe(Framed::Root, name, &bytes)?)?;
        return Ok(frame(Framed::Root, &encode_node(level, &renamed(&refs, spaces))));
    }
    if rest.starts_with(&format!("/{MANIFESTS}/")) {
        let mut manifest = Manifest::decode(name, &bytes)?;
        for entry in manifest.files.values_mut() {
            entry.leaves = match &entry.leaves {
                Leaves::Inline(refs) => Leaves::Inline(renamed(refs, spaces)),
                Leaves::Rooted(root) => Leaves::Rooted(renamed_ref(root, spaces)),
            };
        }
        return Ok(manifest.encode());
    }
    Ok(bytes)
}

/// Moves the space of directory `from` to `to`, as the module says. A
/// directory outside every space with no space at it is moved in memory.
///
/// # Errors
///
/// SQLCODE -915 if something is at `to`, nothing at `from`, the space has
/// or is a copy, or the store cannot be read or written.
pub(crate) fn rename_space(shared: &Shared, from: &Path, to: &Path) -> Result<()> {
    let (f, t) = (keys::space_name(from), keys::space_name(to));
    if newest(shared, &t)?.is_some() {
        return Err(failed("rename", from, &format!("{} holds a database", to.display())));
    }
    let Some(found) = newest(shared, &f)? else { return rename_outside(shared, from, to) };
    if !found.pins.is_empty() || get_if(shared, &keys::marked(&f, DESCRIPTOR))?.is_some() {
        return Err(failed("rename", from, "RULES.md D1541: it has copies, or is one"));
    }
    let objects = list(shared, &format!("{f}/"))?;
    let (manifests, others): (Vec<&String>, Vec<&String>) = objects.iter().partition(|n| n.contains(&format!("/{MANIFESTS}/")));
    for name in others.into_iter().chain(manifests) {
        let rest = name.strip_prefix(f.as_str()).unwrap_or_default();
        let bytes = moved_bytes(name, rest, get(shared, name)?, (&f, &t))?;
        // An object there already is one a move cut short put, the same.
        put_new(shared, &format!("{t}{rest}"), &bytes)?;
    }
    remove_space(shared, &f)
}

/// Moves the directories made outside every space under `from` to `to`.
fn rename_outside(shared: &Shared, from: &Path, to: &Path) -> Result<()> {
    let mut outside = lock(&shared.outside)?;
    if !outside.contains(from) {
        return Err(failed("rename", from, "it does not exist"));
    }
    let moved: Vec<_> = outside.iter().filter(|p| p.starts_with(from)).cloned().collect();
    for old in moved {
        outside.remove(&old);
        if let Ok(rest) = old.strip_prefix(from) {
            outside.insert(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) });
        }
    }
    Ok(())
}
