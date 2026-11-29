//! \[DESIGN\] What the host kinds' calls carry (RULES.md D229, D246 to
//! D254). The table gives each operation's code and its payloads.
//! Replication's kinds and the archive's are in `replication.rs`, and
//! buffer eviction's in `eviction.rs`.
//!
//! ```text
//! kind                    op              CALL payload                               RESULT payload
//! 20 encoding             1 encode        context u64 | argument str | bytes         bytes
//!                         2 decode        context u64 | bytes                        bytes
//!                         3 accepts       argument str                               (nothing)
//! 21 hash function        1 hash          count u32 | bytes...                       digest bytes
//! 22 clock                1 now           (nothing)                                  microseconds i128
//! 23 log storage          1 exists        (nothing)                                  u8
//!                         2 open          (nothing)                                  found u8 | end u64
//!                         3 create        (nothing)                                  (nothing)
//!                         4 append        count u32 | (lsn u64 | bytes)...           (nothing), durable once answered
//!                         5 read          from u64 | max u32                         count u32 | (lsn u64 | bytes)... | more u8
//!                         6 truncate      before u64                                 (nothing)
//! 24 catalog storage      1 open          (nothing)                                  found u8 | last u8 | bytes if last
//!                         2 create        (nothing)                                  (nothing)
//!                         3 record        bytes | compact after u64                  (nothing), durable once answered
//! 25 spill                1 table         (nothing)                                  id u64
//!                         2 run           (nothing)                                  id u64
//!                         3 push          id u64 | count u32 | bytes...              (nothing)
//!                         4 read          id u64 | from u64 | max u32                count u32 | bytes... | more u8
//!                         5 insert        id u64 | count u32 | (key | value)...      (nothing)
//!                         6 get           id u64 | key bytes                         count u32 | bytes...
//!                         7 remove        id u64 | key bytes | value bytes           u8
//!                         8 drop          id u64                                     (nothing)
//! 26 file system          1 open          path str | mode u8 (0 new, 1 write, 2 read)  (nothing)
//!                         2 read          path str | offset u64 | max u32            bytes
//!                         3 write         path str | offset u64 | bytes              (nothing)
//!                         4 size          path str                                   u64
//!                         5 set size      path str | size u64                        (nothing)
//!                         6 sync          path str | u8 (0 none, 1 data, 2 full)     (nothing)
//!                         7 remove        path str                                   (nothing)
//!                         8 exists        path str                                   u8
//!                         9 create dirs   path str                                   (nothing)
//!                         10 read dir     path str                                   strs (count u32)
//!                         11 sync dir     path str                                   (nothing)
//!                         12 lock         path str                                   lock u64
//!                         13 unlock       lock u64                                   (nothing)
//!                         14 rename       from str | to str                          (nothing)
//!                         15 remove tree  path str                                   (nothing)
//! 27 served connections   1 end           id u64                                     u8
//!                         2 cancel        id u64                                     u8
//! 28 listener             1 accept        wait ms u32                                found u8 | peer str
//!                         2 relay         wait ms u32 | bytes to the client           closed u8 | bytes from it
//! 29 package crypto       1 sha256        bytes                                      32 bytes
//!                         2 verify        key 32 | message bytes | signature 64      u8
//! 30 keyring              1 key           name str                                   found u8 | 32 bytes if found
//! 31 background job       1 run           (nothing)                                  u8 0 asked, 1 again after | ms u64
//! ```

use crate::bytes::{Put, Reader};
use crate::error::Result;

/// Kind 20, encoding. Encode a page.
pub const ENCODING_ENCODE: u8 = 1;
/// Kind 20, encoding. Decode a page.
pub const ENCODING_DECODE: u8 = 2;
/// Kind 20, encoding. Whether an argument is taken.
pub const ENCODING_ACCEPTS: u8 = 3;
/// Kind 21, hash function. A digest of parts.
pub const HASH_HASH: u8 = 1;
/// Kind 22, clock. The time now.
pub const CLOCK_NOW: u8 = 1;
/// Kind 23, log storage. Whether the log is there.
pub const LOG_EXISTS: u8 = 1;
/// Kind 23, log storage. Open the log.
pub const LOG_OPEN: u8 = 2;
/// Kind 23, log storage. Create the log.
pub const LOG_CREATE: u8 = 3;
/// Kind 23, log storage. Append records, durably.
pub const LOG_APPEND: u8 = 4;
/// Kind 23, log storage. Read records from a position.
pub const LOG_READ: u8 = 5;
/// Kind 23, log storage. Drop records before a position.
pub const LOG_TRUNCATE: u8 = 6;
/// Kind 24, catalog storage. Open the store.
pub const CATALOG_OPEN: u8 = 1;
/// Kind 24, catalog storage. Create the store.
pub const CATALOG_CREATE: u8 = 2;
/// Kind 24, catalog storage. Record an image, durably.
pub const CATALOG_RECORD: u8 = 3;
/// Kind 25, spill. A new table.
pub const SPILL_TABLE: u8 = 1;
/// Kind 25, spill. A new run.
pub const SPILL_RUN: u8 = 2;
/// Kind 25, spill. Records pushed onto a run.
pub const SPILL_PUSH: u8 = 3;
/// Kind 25, spill. A page of a run's records.
pub const SPILL_READ: u8 = 4;
/// Kind 25, spill. Values inserted into a table.
pub const SPILL_INSERT: u8 = 5;
/// Kind 25, spill. A table's values under a key.
pub const SPILL_GET: u8 = 6;
/// Kind 25, spill. A value removed from a table.
pub const SPILL_REMOVE: u8 = 7;
/// Kind 25, spill. A table or run dropped.
pub const SPILL_DROP: u8 = 8;
/// Kind 26, file system. Open or create a file.
pub const FILES_OPEN: u8 = 1;
/// Kind 26, file system. Read at an offset.
pub const FILES_READ: u8 = 2;
/// Kind 26, file system. Write at an offset.
pub const FILES_WRITE: u8 = 3;
/// Kind 26, file system. A file's size.
pub const FILES_SIZE: u8 = 4;
/// Kind 26, file system. Set a file's size.
pub const FILES_SET_SIZE: u8 = 5;
/// Kind 26, file system. Make a file durable.
pub const FILES_SYNC: u8 = 6;
/// Kind 26, file system. Remove a file.
pub const FILES_REMOVE: u8 = 7;
/// Kind 26, file system. Whether a path is there.
pub const FILES_EXISTS: u8 = 8;
/// Kind 26, file system. Create directories.
pub const FILES_CREATE_DIRS: u8 = 9;
/// Kind 26, file system. A directory's entries.
pub const FILES_READ_DIR: u8 = 10;
/// Kind 26, file system. Make a directory's entries durable.
pub const FILES_SYNC_DIR: u8 = 11;
/// Kind 26, file system. Lock a path.
pub const FILES_LOCK: u8 = 12;
/// Kind 26, file system. Give a lock up.
pub const FILES_UNLOCK: u8 = 13;
/// Kind 26, file system. Rename a path.
pub const FILES_RENAME: u8 = 14;
/// Kind 26, file system. Remove a directory and all it holds.
pub const FILES_REMOVE_TREE: u8 = 15;
/// Kind 26, file system. The mode of an open that creates a new file.
pub const FILES_MODE_NEW: u8 = 0;
/// Kind 26, file system. The mode of an open for reading and writing.
pub const FILES_MODE_WRITE: u8 = 1;
/// Kind 26, file system. The mode of an open for reading only.
pub const FILES_MODE_READ: u8 = 2;
/// Kind 27, served connections. End one.
pub const SERVED_END: u8 = 1;
/// Kind 27, served connections. Cancel what one runs.
pub const SERVED_CANCEL: u8 = 2;
/// Kind 28, listener. Wait for the next connection.
pub const LISTENER_ACCEPT: u8 = 1;
/// Kind 28, listener. Relay bytes both ways.
pub const LISTENER_RELAY: u8 = 2;
/// Kind 29, package crypto. A SHA-256 digest.
pub const CRYPTO_SHA256: u8 = 1;
/// Kind 29, package crypto. Check an Ed25519 signature.
pub const CRYPTO_VERIFY: u8 = 2;
/// Kind 30, keyring. A key by name.
pub const KEYRING_KEY: u8 = 1;
/// Kind 31, background job. Run once.
pub const JOB_RUN: u8 = 1;

/// Writes `parts`, counted.
pub fn put_parts(out: &mut Vec<u8>, parts: &[&[u8]]) {
    out.put_u32(super::count(parts.len()));
    for part in parts {
        out.put_bytes(part);
    }
}

/// Reads counted parts.
///
/// # Errors
///
/// As the reader's.
pub fn parts(r: &mut Reader<'_>) -> Result<Vec<Vec<u8>>> {
    let n = r.u32()?;
    (0..n).map(|_| r.bytes().map(<[u8]>::to_vec)).collect()
}

/// Writes records, each with its position.
pub fn put_records(out: &mut Vec<u8>, records: &[(u64, Vec<u8>)]) {
    out.put_u32(super::count(records.len()));
    for (lsn, bytes) in records {
        out.put_u64(*lsn);
        out.put_bytes(bytes);
    }
}

/// Reads records, each with its position.
///
/// # Errors
///
/// As the reader's.
pub fn records(r: &mut Reader<'_>) -> Result<Vec<(u64, Vec<u8>)>> {
    let n = r.u32()?;
    (0..n).map(|_| Ok((r.u64()?, r.bytes()?.to_vec()))).collect()
}
