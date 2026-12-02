//! \[EXTENSION\] The backups a target holds, and a backup's chain
//! (RULES.md D160, D161, D162). A chain is an incremental backup, then the
//! one it follows, and so on to a full one. A backup is in its target once its manifest
//! is, which it writes last.

use std::sync::Arc;

use crate::backup::manifest::Manifest;
use crate::backup::object::{ObjectIn, Reading};
use crate::backup::{BACKUPS, BackupKind, BackupTarget, MANIFEST, backup_prefix, damaged};
use crate::error::{Code, Result, SqlError};

/// \[EXTENSION\] The bound on a chain's length. A chain longer is refused
/// as damage, as a cycle among the manifests' parents (RULES.md R-CF-6).
pub const MAX_CHAIN: usize = 10_000;

/// \[EXTENSION\] The ids of the backups `target` holds whole, in the order
/// they were taken.
///
/// # Errors
///
/// As the target fails.
pub fn backup_ids(target: &dyn BackupTarget) -> Result<Vec<String>> {
    let names = target.list(BACKUPS)?;
    let id = |n: &String| n.strip_prefix(BACKUPS)?.strip_suffix(MANIFEST)?.strip_suffix('/').map(str::to_owned);
    let mut ids: Vec<String> = names.iter().filter_map(id).filter(|i| !i.contains('/')).collect();
    ids.sort();
    Ok(ids)
}

/// \[EXTENSION\] The manifest of backup `id` of `target`, or of the newest
/// if `id` is empty.
///
/// # Errors
///
/// SQLCODE -910 if there is no such backup. SQLCODE -916 (SQLSTATE TBB01)
/// if its manifest is damaged, or names another id. Else as the target
/// fails.
pub fn manifest_of(target: &Arc<dyn BackupTarget>, id: &str, reading: &Reading) -> Result<Manifest> {
    let id = if id.is_empty() {
        backup_ids(&**target)?
            .pop()
            .ok_or_else(|| SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D161: {} holds no backup", target.location())))?
    } else {
        id.to_owned()
    };
    let name = format!("{}{MANIFEST}", backup_prefix(&id));
    if !target.list(&name)?.contains(&name) {
        return Err(SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D161: {} holds no backup {id}", target.location())));
    }
    // Read block by block, as written (RULES.md D1629). The object's own
    // damage is told as it is, and the manifest's format's as its object's.
    let mut object = ObjectIn::open(target, &name, reading)?;
    let mut failed = None;
    let read = Manifest::read(|| object.next().inspect_err(|e| failed = Some(e.clone())));
    let manifest = match (read, failed) {
        (Ok(manifest), _) => manifest,
        (Err(_), Some(e)) => return Err(e),
        (Err(e), None) => return Err(damaged(&name, &e.msg)),
    };
    if manifest.id != id {
        return Err(damaged(&name, &format!("it is the manifest of {}", manifest.id)));
    }
    Ok(manifest)
}

/// \[EXTENSION\] The chain of backup `id` (newest if empty) of `target`.
/// It is that backup, then each it follows, the last a full backup.
///
/// # Errors
///
/// As `manifest_of`, for each. SQLCODE -916 (SQLSTATE TBB01) if a parent
/// is missing, or the chain is longer than `MAX_CHAIN`.
pub fn chain_of(target: &Arc<dyn BackupTarget>, id: &str, reading: &Reading) -> Result<Vec<Manifest>> {
    let mut chain = vec![manifest_of(target, id, reading)?];
    while let Some(last) = chain.last().filter(|m| m.kind == BackupKind::Incremental) {
        if chain.len() >= MAX_CHAIN {
            return Err(damaged(&backup_prefix(&last.id), "its chain of parents does not end"));
        }
        let parent = last.parent.clone();
        let found = manifest_of(target, &parent, reading).map_err(|e| {
            if e.code == Code::Api { damaged(&backup_prefix(&parent), "a backup follows it, and it is missing") } else { e }
        })?;
        chain.push(found);
    }
    Ok(chain)
}

// Unit tests of a manifest written and read in its target (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::MemoryTarget;
    use crate::backup::manifest::{Chunk, ManifestFile, chunk_digest};
    use crate::backup::object::{ObjectOut, Writing};
    use crate::disk::encoding::Pipeline;
    use crate::log::Lsn;

    /// Chunks past what one block's 64 MiB lists, at 17 bytes each.
    const MANY: usize = 4_000_000;

    /// Verifies: [EXTENSION] RULES.md D161, D1629, a fixed defect. A
    /// backup's manifest listing four million chunks, 244 GiB of files,
    /// more than one block of 64 MiB holds, is written to its target and
    /// read back whole as a restore reads it. Written as one block, it was
    /// refused as too long, so this failed without the fix.
    #[test]
    fn a_manifest_longer_than_a_block_is_written_and_read_back() {
        let crc: Arc<dyn crate::hash::HashFunction> = Arc::new(crate::hash::crc::Crc::new(crate::hash::crc::CRC32_ISCSI).unwrap());
        let writing = Writing { hash: Arc::clone(&crc), pipeline: Pipeline::none() };
        let reading = Reading { hashes: vec![crc], encodings: Vec::new() };
        let chunks = (0..MANY).map(|n| Chunk { digest: chunk_digest(&n.to_le_bytes()), present: true }).collect();
        let file = ManifestFile { within: "data".into(), owner: "DATABASE".into(), length: 1, chunks };
        let m = Manifest {
            id: "B1".into(),
            kind: BackupKind::Full,
            parent: String::new(),
            timeline: 1,
            from: Lsn(1),
            through: Lsn(2),
            stop: Lsn(3),
            started: 0,
            ended: 1,
            label: String::new(),
            records: 0,
            bytes: 0,
            files: vec![file],
        };
        let target: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:wide"));
        let mut object = ObjectOut::begin(&*target, &format!("{}{MANIFEST}", backup_prefix("B1")), &writing).unwrap();
        m.write(|block| object.block(block)).unwrap();
        object.finish().unwrap();
        assert_eq!(manifest_of(&target, "B1", &reading).unwrap(), m);
    }
}
