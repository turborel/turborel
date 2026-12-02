//! \[DESIGN\] The storage foundation (RULES.md D30). Its local components
//! keep bytes in files. Each knows nothing of the components built on it.
//! From the bottom up, they are these.
//!
//! * `io` does positional file I/O on every supported platform, behind a
//!   pluggable file system.
//! * `memory` is a file system in memory, for databases kept nowhere else.
//! * `encoding` is the pipeline of optional encodings, compression and
//!   encryption, that the block manager and the pager pass data through.
//! * `features` is what every file declares it requires of a reader, and
//!   what it uses that a reader may ignore (RULES.md D1640).
//! * `block` is the block manager, an append-only file of checksummed
//!   blocks.
//! * `pager` is a file of fixed-size checksummed pages, updated in place.
//! * `shadow` is a file system whose files change only a committed batch
//!   of writes at a time. The batch waits in side files of blocks.
//! * `store` is a file system whose files are kept in an object store,
//!   as immutable objects, with a local cache, and which keeps the
//!   versions checkpoints and copies read (RULES.md D1530).
//! * `buffer` is the buffer pool. It caches the pages of pager files and
//!   the blocks of block files in memory, under a pluggable eviction
//!   policy.
//!
//! Every component keeps statistics of its own work, which the components
//! above read to tune themselves.

pub mod block;
pub mod buffer;
mod earlier;
pub mod encoding;
pub mod features;
pub mod io;
pub mod memory;
pub mod pager;
pub mod shadow;
pub mod store;
