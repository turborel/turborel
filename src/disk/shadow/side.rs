//! \[DESIGN\] The side files of shadow files (RULES.md D30). This is the
//! blocks they hold, and how a file is recovered from them as it is opened
//! (see `disk/shadow.rs`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::GRANULE;
use crate::bytes::{Put, Reader};
use crate::disk::block::{BlockFile, BlockId, BlockOptions, damaged, half_made};
use crate::disk::encoding::Pipeline;
use crate::disk::io::{Durability, FileSystem, OpenMode};
use crate::error::{Code, Result, SqlError};
use crate::hash::HashFunction;
use crate::hash::xxhash::Xxh3Map;

/// The bits of a byte's position within its granule.
pub(super) const GRANULE_BITS: u32 = 12;
const GRANULE_BYTES: u64 = 1 << GRANULE_BITS;
pub(super) const KIND_GRANULE: u8 = 0;
pub(super) const KIND_SIZE: u8 = 1;
const KIND_COMMIT: u8 = 2;
const KIND_LIMIT: u8 = 3;
const KIND_REMOVE: u8 = 4;
const KIND_STALE: u8 = 5;
const KIND_PREPARED: u8 = 6;

/// \[DESIGN\] The endings of the names of a file's two side files. Each is
/// named as the file with one of these added.
pub(super) const SIDES: [&str; 2] = [".shadow0", ".shadow1"];

/// Side file `which` (0 or 1) of the file at `path`.
pub(super) fn side_path(path: &Path, which: usize) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(SIDES.get(which).copied().unwrap_or_default());
    PathBuf::from(name)
}

/// The file whose side file is at `side`, if `side` is a side file's path.
/// Its ending is compared in either case, as a file system may.
pub(super) fn base_of(side: &Path) -> Option<PathBuf> {
    let name = side.file_name()?.to_str()?;
    let cut = name.len().checked_sub(SIDES.first()?.len())?;
    let (base, ending) = (name.get(..cut)?, name.get(cut..)?);
    let is_side = !base.is_empty() && SIDES.iter().any(|s| s.eq_ignore_ascii_case(ending));
    is_side.then(|| side.with_file_name(base))
}

/// Where a shadowed file is. It names the file system under the shadowing,
/// the file's path, and the hash its side files' blocks are checked with.
pub(super) struct At {
    pub(super) fs: Arc<dyn FileSystem>,
    pub(super) path: PathBuf,
    pub(super) hash: Arc<dyn HashFunction>,
    /// The newest checkpoint whose image is recorded, by the position its
    /// capture holds through, if one is. A batch prepared for one at or
    /// before it is the file's (RULES.md D4040).
    pub(super) decided: Option<u64>,
}

impl At {
    /// Makes the creation or removal of the file durable in its directory.
    pub(super) fn sync_dir(&self) -> Result<()> {
        match self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            Some(dir) => self.fs.sync_dir(dir),
            None => Ok(()),
        }
    }

    /// An empty side file `which`, replacing any there. It is made, synced
    /// and synced in its directory (`BlockFile::create`).
    pub(super) fn fresh_side(&self, which: usize) -> Result<BlockFile> {
        let path = side_path(&self.path, which);
        if self.fs.exists(&path)? {
            self.fs.remove(&path)?;
        }
        BlockFile::create(&*self.fs, &path, Arc::clone(&self.hash), Pipeline::none(), BlockOptions::default())
    }
}

/// What a side file's block says.
pub(super) enum Op {
    /// The content of a run of whole granules, from the first's number.
    Granule(u64, Vec<u8>),
    Size(u64),
    Commit,
    Limit(u64),
    /// The file is removed.
    Remove,
    /// A granule's blocks before this one no longer count, because a cut
    /// dropped it and nothing rewrote it.
    Stale(u64),
    /// The batch is whole and synced, for the checkpoint whose capture
    /// holds through this position. It is the file's once that
    /// checkpoint's image is recorded (RULES.md D4040).
    Prepared(u64),
}

pub(super) fn encode(op: &Op) -> Vec<u8> {
    let mut out = Vec::new();
    match op {
        Op::Granule(number, content) => return granule_payload(*number, content),
        Op::Size(size) => {
            out.put_u8(KIND_SIZE);
            out.put_u64(*size);
        }
        Op::Commit => out.put_u8(KIND_COMMIT),
        Op::Limit(limit) => {
            out.put_u8(KIND_LIMIT);
            out.put_u64(*limit);
        }
        Op::Remove => out.put_u8(KIND_REMOVE),
        Op::Stale(number) => {
            out.put_u8(KIND_STALE);
            out.put_u64(*number);
        }
        Op::Prepared(through) => {
            out.put_u8(KIND_PREPARED);
            out.put_u64(*through);
        }
    }
    out
}

pub(super) fn decode(bytes: &[u8]) -> Result<Op> {
    let mut r = Reader::new(bytes, "shadow block");
    let op = match r.u8()? {
        KIND_GRANULE => {
            let first = r.u64()?;
            let content = r.rest().to_vec();
            if content.is_empty() || content.len().checked_rem(GRANULE) != Some(0) {
                return Err(r.corrupt("its granules are not whole"));
            }
            Op::Granule(first, content)
        }
        KIND_SIZE => Op::Size(r.u64()?),
        KIND_COMMIT => Op::Commit,
        KIND_LIMIT => Op::Limit(r.u64()?),
        KIND_REMOVE => Op::Remove,
        KIND_STALE => Op::Stale(r.u64()?),
        KIND_PREPARED => Op::Prepared(r.u64()?),
        _ => return Err(r.corrupt("its kind is not known")),
    };
    r.finish()?;
    Ok(op)
}

/// The error for a granule held shorter than a granule.
fn short(number: u64) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[DESIGN] granule {number} of a shadow file is held short"))
}

/// Where a granule's newest content is in the side file that holds it
/// (`Side::found`).
#[derive(Clone, Copy)]
pub(super) enum Held<'a> {
    /// In memory, written while held.
    Memory(&'a [u8]),
    /// In this block of the side file.
    Block(BlockId),
}

/// Fills `out` from granule `number`'s `content`, held in memory, from
/// byte `within` of it.
pub(super) fn copy_content(number: u64, content: &[u8], within: usize, out: &mut [u8]) -> Result<()> {
    let to = within.saturating_add(out.len());
    out.copy_from_slice(content.get(within..to).ok_or_else(|| short(number))?);
    Ok(())
}

/// Granules of a read in blocks of one side file, each after the last in
/// the read, read together once all are found (RULES.md D3842). It names
/// the side file, the blocks, the byte of the first granule the read
/// starts at, and the bytes of the read's buffer they fill.
pub(super) struct InBlocks<'a> {
    pub(super) side: &'a Side,
    pub(super) blocks: Vec<BlockId>,
    pub(super) within: usize,
    pub(super) fills: std::ops::Range<usize>,
}

impl InBlocks<'_> {
    /// Reads them into `buf`.
    pub(super) fn read(&self, buf: &mut [u8]) -> Result<()> {
        self.side.read_blocks(&self.blocks, self.within, buf.get_mut(self.fills.clone()).unwrap_or_default())
    }
}

/// `content` with `from` copied over it from `within`.
pub(super) fn patched(mut content: Vec<u8>, within: usize, from: &[u8]) -> Vec<u8> {
    if let Some(to) = content.get_mut(within..within.saturating_add(from.len())) {
        to.copy_from_slice(from);
    }
    content
}

/// The granule `number`'s offset in the file.
pub(super) fn offset(number: u64) -> u64 {
    number.saturating_mul(GRANULE_BYTES)
}

/// The granule a byte's `position` is in, and where in it.
pub(super) fn granule_of(position: u64) -> (u64, usize) {
    (position >> GRANULE_BITS, usize::try_from(position & (GRANULE_BYTES - 1)).unwrap_or_default())
}

/// The bytes before a granule block's content, its kind and first number.
const GRANULE_HEAD: usize = 9;

/// \[DESIGN\] The payload of the block a side file holds a granule in,
/// written over in place by every later write of the granule (RULES.md
/// D3490).
pub(super) const GRANULE_PAYLOAD: usize = GRANULE_HEAD + GRANULE;

/// The payload of a block of the granules `content` from granule `first`.
pub(super) fn granule_payload(first: u64, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(GRANULE_HEAD.saturating_add(content.len()));
    out.put_u8(KIND_GRANULE);
    out.put_u64(first);
    out.extend_from_slice(content);
    out
}

/// The payloads of the blocks of `content`, whole granules from `first`,
/// a block for each granule.
pub(super) fn granule_payloads(first: u64, content: &[u8]) -> Vec<Vec<u8>> {
    (first..).zip(content.chunks(GRANULE)).map(|(number, granule)| granule_payload(number, granule)).collect()
}

/// A side file and the granules whose newest content it holds, in it or
/// in memory. The file is made when the first block is appended.
pub(super) struct Side {
    pub(super) blocks: Option<Arc<BlockFile>>,
    /// The block of each granule it holds in the file. Each block holds one
    /// granule, and each granule has one block (RULES.md D3490).
    pub(super) granules: Xxh3Map<u64, BlockId>,
    /// Granules written while held, newer than those of `granules`.
    pub(super) held: Xxh3Map<u64, Vec<u8>>,
    /// Granules with a block in the file that a cut left no longer the
    /// file's, so copying the side file after a crash skips them. Each
    /// keeps its block, which a write of it after the cut takes again.
    pub(super) stale: Xxh3Map<u64, BlockId>,
    /// Which of the two side files it is.
    pub(super) which: usize,
    /// The least size the file had while this side file was written to.
    pub(super) limit: u64,
}

impl Side {
    /// Side file `which`, not yet made, of a file of size `limit`.
    pub(super) fn new(which: usize, limit: u64) -> Side {
        Side { blocks: None, granules: Xxh3Map::default(), held: Xxh3Map::default(), stale: Xxh3Map::default(), which, limit }
    }

    /// Whether it holds no granule.
    pub(super) fn is_empty(&self) -> bool {
        self.granules.is_empty() && self.held.is_empty()
    }

    /// The bytes of its blocks.
    pub(super) fn bytes(&self) -> u64 {
        self.blocks.as_ref().map_or(0, |b| b.end().0.saturating_sub(b.first().0))
    }

    /// The side file, made first if it is not yet.
    fn made(&mut self, at: &At) -> Result<Arc<BlockFile>> {
        if let Some(blocks) = &self.blocks {
            return Ok(Arc::clone(blocks));
        }
        let blocks = Arc::new(at.fresh_side(self.which)?);
        self.blocks = Some(Arc::clone(&blocks));
        Ok(blocks)
    }

    /// Puts `content`, whole granules from `first`, a block for each
    /// granule (RULES.md D3490). A granule with a block, or one a cut made
    /// stale, is written over in it, and the others' blocks are appended
    /// together. So a granule has one block however often, and by whatever
    /// writes, it is written, and the side file holds it once. The blocks
    /// of granules next to each other written together lie end to end, so
    /// a page written again is one write. Each granule's content is then
    /// its block's.
    pub(super) fn place(&mut self, at: &At, first: u64, content: &[u8]) -> Result<()> {
        if content.is_empty() {
            return Ok(());
        }
        let (mut over, mut over_blocks, mut over_payloads) = (Vec::new(), Vec::new(), Vec::new());
        let (mut fresh, mut fresh_payloads) = (Vec::new(), Vec::new());
        for (number, payload) in (first..).zip(granule_payloads(first, content)) {
            if let Some(&block) = self.granules.get(&number).or_else(|| self.stale.get(&number)) {
                over.push(number);
                over_blocks.push(block);
                over_payloads.push(payload);
            } else {
                fresh.push(number);
                fresh_payloads.push(payload);
            }
        }
        let blocks = self.made(at)?;
        if !over_blocks.is_empty() {
            blocks.overwrite_each(&over_blocks, &over_payloads, GRANULE_PAYLOAD)?;
        }
        let appended = if fresh_payloads.is_empty() { Vec::new() } else { blocks.append_all(&fresh_payloads)? };
        for (number, block) in over.into_iter().zip(over_blocks).chain(fresh.into_iter().zip(appended)) {
            self.newest_in(number, block);
        }
        Ok(())
    }

    /// Makes `block` hold the newest content of granule `number`.
    fn newest_in(&mut self, number: u64, block: BlockId) {
        self.held.remove(&number);
        self.stale.remove(&number);
        self.granules.insert(number, block);
    }

    /// The blocks of the `count` granules from `first`, if each has one.
    pub(super) fn blocks_of(&self, first: u64, count: u64) -> Option<Vec<BlockId>> {
        (first..first.saturating_add(count)).map(|number| self.granules.get(&number).copied()).collect()
    }

    /// Where granule `number`'s newest content is, if it holds it. A read
    /// looks a granule up once, not once to find the side file that holds
    /// it and again to copy it (RULES.md D3842).
    pub(super) fn found(&self, number: u64) -> Option<Held<'_>> {
        if let Some(content) = self.held.get(&number) {
            return Some(Held::Memory(content));
        }
        self.blocks.as_ref().and(self.granules.get(&number)).map(|&block| Held::Block(block))
    }

    /// Fills `out` from granule `number`'s content as it holds it, from
    /// byte `within` of it, and says whether it holds it. The content comes
    /// from memory, or from one read of its block, unchecked, as the file's
    /// own bytes are read (RULES.md D471).
    pub(super) fn copy_held(&self, number: u64, within: usize, out: &mut [u8]) -> Result<bool> {
        match self.found(number) {
            Some(Held::Memory(content)) => copy_content(number, content, within, out).map(|()| true),
            Some(Held::Block(block)) => self.read_blocks(&[block], within, out).map(|()| true),
            None => Ok(false),
        }
    }

    /// Fills `out` from the content of the granules in `blocks`, in order,
    /// from byte `within` of the first, unchecked as `copy_held` reads one.
    /// Blocks that lie end to end, as those of a page's granules written
    /// together do, are read with one read (RULES.md D3842).
    pub(super) fn read_blocks(&self, blocks: &[BlockId], within: usize, out: &mut [u8]) -> Result<()> {
        let file = self.blocks.as_ref().ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a side file not yet made holds no block"))?;
        file.read_payloads_at(blocks, GRANULE_PAYLOAD, (GRANULE_HEAD, within), out)
    }

    /// Forgets the granules after granule `kept` and those wholly past
    /// `size`, and lowers the limit to `size`. Those forgotten that have a
    /// block are noted stale.
    pub(super) fn cut(&mut self, kept: u64, size: u64) {
        let stale = &mut self.stale;
        self.granules.retain(|&n, &mut block| {
            let stays = n <= kept && offset(n) < size;
            if !stays {
                stale.insert(n, block);
            }
            stays
        });
        self.held.retain(|&n, _| n <= kept && offset(n) < size);
        self.limit = self.limit.min(size);
    }
}

/// Recovers the file at `at` from its side files. One ending in a commit
/// block is copied into it, the file made if it is not there, or the file
/// is removed if the batch removed it. So is one ending in a block saying
/// it was prepared for a checkpoint whose image `at` names as recorded
/// (RULES.md D4040). The side files are then thrown away. A crash can tear
/// a block written over, so invalid bytes before valid blocks are no
/// damage in a side file with neither block. One with either was synced
/// whole before it, so there they are damage, whatever they look like, and
/// it is refused (SQLCODE -916). One a crash left half made is thrown away
/// too (RULES.md D4319).
pub(super) fn recover(at: &At) -> Result<()> {
    for which in 0..SIDES.len() {
        let side = side_path(&at.path, which);
        if !at.fs.exists(&side)? {
            continue;
        }
        let formats = (&[Arc::clone(&at.hash)][..], &[][..]);
        let (blocks, found) = match BlockFile::open_uncut(&*at.fs, &side, formats, BlockOptions::default(), BlockId(0)) {
            Ok(opened) => opened,
            // [DESIGN] RULES.md D4319. Half made, it holds nothing.
            Err(e) if half_made(&*at.fs, &side, &e)? => {
                at.fs.remove(&side)?;
                continue;
            }
            Err(e) => return Err(e),
        };
        let (ops, ended) = read_ops(&blocks)?;
        if let Some(next) = found.follows
            && (ended != Ended::Open || ends_whole(&blocks)?)
        {
            return Err(damaged(&side, &found, next));
        }
        drop(blocks);
        if ended.is_committed(at.decided) {
            apply(at, ops)?;
        }
        at.fs.remove(&side)?;
    }
    Ok(())
}

/// Whether the block that ends `blocks` is a commit block or one saying
/// the batch was prepared.
fn ends_whole(blocks: &BlockFile) -> Result<bool> {
    Ok(blocks.last_block()?.is_some_and(|last| matches!(decode(&last), Ok(Op::Commit | Op::Prepared(_)))))
}

/// How a side file ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ended {
    /// In neither a commit block nor a prepared one.
    Open,
    /// In a block saying it was prepared for the checkpoint whose capture
    /// holds through the position, and no commit block.
    Prepared(u64),
    /// In a commit block.
    Committed,
}

impl Ended {
    /// \[DESIGN\] (RULES.md D4040) Whether the batch is the file's, the
    /// newest checkpoint whose image is recorded holding through `decided`,
    /// if one is. A batch prepared for a later checkpoint is not, as a
    /// crash came before that checkpoint's image was recorded.
    pub(super) fn is_committed(self, decided: Option<u64>) -> bool {
        match self {
            Ended::Open => false,
            Ended::Prepared(through) => decided.is_some_and(|d| through <= d),
            Ended::Committed => true,
        }
    }
}

/// Copies the operations of a committed side file into the file at `at`.
/// The file is removed if they say so. Otherwise it is made if missing, cut
/// to the limit, given each granule's newest content but those a cut made
/// stale, and given its size.
fn apply(at: &At, ops: Vec<Op>) -> Result<()> {
    let exists = at.fs.exists(&at.path)?;
    if ops.iter().any(|op| matches!(op, Op::Remove)) {
        if exists {
            at.fs.remove(&at.path)?;
            at.sync_dir()?;
        }
        return Ok(());
    }
    let base = at.fs.open(&at.path, if exists { OpenMode::ReadWrite } else { OpenMode::CreateNew })?;
    if let Some(limit) = ops.iter().find_map(|op| if let Op::Limit(limit) = op { Some(*limit) } else { None }) {
        base.set_size(limit)?;
    }
    let (mut newest, mut size) = (BTreeMap::new(), None);
    for op in ops {
        match op {
            Op::Granule(first, content) => {
                for (number, granule) in (first..).zip(content.chunks(GRANULE)) {
                    newest.insert(number, granule.to_vec());
                }
            }
            Op::Stale(number) => {
                newest.remove(&number);
            }
            Op::Size(to) => size = Some(to),
            Op::Commit | Op::Limit(_) | Op::Remove | Op::Prepared(_) => {}
        }
    }
    for (number, content) in newest {
        base.write_all_at(&content, offset(number))?;
    }
    if let Some(to) = size {
        base.set_size(to)?;
    }
    base.sync(Durability::Full)?;
    if exists { Ok(()) } else { at.sync_dir() }
}

/// The operations of a side file up to its commit, and how it ends.
pub(super) fn read_ops(blocks: &BlockFile) -> Result<(Vec<Op>, Ended)> {
    let mut cursor = blocks.cursor(blocks.first());
    let mut payload = Vec::new();
    let mut ops = Vec::new();
    let mut ended = Ended::Open;
    while cursor.next(&mut payload)?.is_some() {
        match decode(&payload)? {
            Op::Commit => return Ok((ops, Ended::Committed)),
            Op::Prepared(through) => ended = Ended::Prepared(through),
            op @ (Op::Granule(..) | Op::Size(_) | Op::Limit(_) | Op::Remove | Op::Stale(_)) => ops.push(op),
        }
    }
    Ok((ops, ended))
}
