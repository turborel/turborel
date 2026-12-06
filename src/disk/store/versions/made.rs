//! What a store makes of a kept checkpoint: a copy's first manifest, the
//! kept checkpoint's manifest it is made of, and a copy's making cut
//! short dropped (RULES.md D1540).

use std::path::Path;

use super::super::keys::{self, DESCRIPTOR};
use super::super::manifest::{CheckpointObject, Descriptor, Manifest};
use super::super::space::Space;
use super::super::{StoreFileSystem, get, get_if, list};
use super::refused;
use crate::error::Result;

impl StoreFileSystem {
    /// Drops what a making of copy `copy` of `dir` cut short before its pin
    /// left: its records, its descriptor naming `dir`, and no manifest.
    pub(super) fn drop_unmade(&self, dir: &Path, copy: &Path) -> Result<()> {
        let name = keys::space_name(copy);
        let ours = match get_if(&self.shared, &keys::marked(&name, DESCRIPTOR))? {
            Some(bytes) => Descriptor::decode(&keys::marked(&name, DESCRIPTOR), &bytes)?.parent == dir,
            None => true,
        };
        let objects = list(&self.shared, &format!("{name}/-"))?;
        if !ours || objects.is_empty() || !list(&self.shared, &keys::manifests(&name))?.is_empty() {
            return Err(refused(&format!("{} is no copy of this database", copy.display())));
        }
        super::super::moved::remove_space(&self.shared, &name)
    }

    /// The manifest of kept checkpoint `through` of `space`, whose object
    /// must name it.
    pub(in crate::disk::store) fn kept_manifest(&self, space: &Space, through: u64) -> Result<Manifest> {
        let Some(seq) = space.live()?.kept.iter().find(|k| k.through == through).map(|k| k.seq) else {
            return Err(refused(&format!("checkpoint {through} of {} is not kept", space.dir.display())));
        };
        let object = keys::checkpoint(&space.name, through, seq);
        if CheckpointObject::decode(&object, &get(&self.shared, &object)?)?.seq != seq {
            return Err(refused(&format!("checkpoint {through} of {} names another manifest", space.dir.display())));
        }
        let name = keys::manifest(&space.name, seq);
        Manifest::decode(&name, &get(&self.shared, &name)?)
    }
}

/// The number of a copy's first manifest, which its sweep keeps until it
/// is settled, as an opening cut short puts the copy back by it.
pub(in crate::disk::store) const FIRST_SEQ: u64 = 1;

/// The first manifest of a copy of the checkpoint whose manifest is
/// `parent`. It names the parent's files but its log, which the copy
/// makes anew, and its member file, and nothing of its pins or
/// checkpoints.
pub(in crate::disk::store) fn first_manifest(parent: Manifest) -> Manifest {
    let log = Path::new(crate::db::LOG_DIR);
    // The member file is its node's own (RULES.md D3670), so the copy's
    // first opening records what the copy is.
    let member = Path::new(crate::db::MEMBER_FILE);
    let files = parent.files.into_iter().filter(|(p, _)| !p.starts_with(log) && p.as_path() != member).collect();
    Manifest {
        seq: FIRST_SEQ,
        epoch: 1,
        next_file: parent.next_file,
        dirs: parent.dirs,
        files,
        pins: Vec::new(),
        kept: Vec::new(),
        journal: None,
    }
}
