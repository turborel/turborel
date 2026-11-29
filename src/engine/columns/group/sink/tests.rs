//! Unit tests of an extent's head naming it whole, and of a torn or
//! altered extent refused (RULES.md D1146, R-TEST-1).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{Sink, head_of};
use crate::disk::pager::PageId;
use crate::error::Code;
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::hash::{Digest, HashFunction, HashId};

fn hash() -> Arc<dyn HashFunction> {
    Arc::new(Crc::new(CRC32_ISCSI).unwrap())
}

/// Verifies: [DESIGN] RULES.md D1146. The head of an extent finished
/// names its rows, pages, header and length. No page is numbered 0. An
/// extent cut short, or with a byte changed past its head, fails.
#[test]
fn an_extent_head_names_it_and_refuses_a_torn_one() {
    let sink = Sink::new(hash()).unwrap();
    let first = sink.next().unwrap();
    assert_ne!(first, 0, "page 0 reads as none");
    assert_eq!(sink.put(&[1; 100]).unwrap(), PageId(first));
    let second = sink.put(&[2; 200]).unwrap();
    let extent = sink.finish((10, 19, 10), second).unwrap();
    let head = head_of(&*hash(), &extent).unwrap();
    assert_eq!((head.first, head.last, head.rows, head.pages, head.header), (10, 19, 10, 2, second.0));
    assert_eq!(head.length, u64::try_from(extent.len()).unwrap());
    assert!(head_of(&*hash(), &extent[..extent.len() - 1]).is_err(), "torn");
    let mut changed = extent.clone();
    let last = changed.len() - 10;
    changed[last] ^= 1;
    assert!(head_of(&*hash(), &changed).is_err(), "changed");
}

/// A hash plug-in that panics once told to, as CRC-32C until then.
struct Panics {
    crc: Crc,
    now: AtomicBool,
}

impl HashFunction for Panics {
    fn id(&self) -> HashId {
        self.crc.id()
    }
    fn name(&self) -> &'static str {
        "a panicking hash"
    }
    fn digest_len(&self) -> usize {
        self.crc.digest_len()
    }
    fn hash_parts(&self, parts: &[&[u8]]) -> Digest {
        assert!(!self.now.load(Ordering::Relaxed), "the plug-in panics");
        self.crc.hash_parts(parts)
    }
}

/// Verifies: [DESIGN] RULES.md R-ERR-4, D1146. A hash plug-in that
/// panics while a page is put poisons the extent's lock. The next number,
/// the next page and the extent finished are then refused with SQLCODE
/// -910, not used half written. Each fails if the poison is passed over
/// (R-TEST-7).
#[test]
fn an_extent_whose_plug_in_panicked_is_refused() {
    let panics = Arc::new(Panics { crc: Crc::new(CRC32_ISCSI).unwrap(), now: AtomicBool::new(false) });
    let plugged: Arc<dyn HashFunction> = Arc::<Panics>::clone(&panics);
    let sink = Sink::new(plugged).unwrap();
    sink.put(&[1; 100]).unwrap();
    panics.now.store(true, Ordering::Relaxed);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink.put(&[2; 100])));
    assert!(panicked.is_err(), "the plug-in panicked");
    panics.now.store(false, Ordering::Relaxed);
    assert_eq!(sink.next().err().map(|e| e.code), Some(Code::Api), "the next number");
    assert_eq!(sink.put(&[3; 100]).err().map(|e| e.code), Some(Code::Api), "the next page");
    assert_eq!(sink.finish((1, 2, 2), PageId(1)).err().map(|e| e.code), Some(Code::Api), "the extent");
}
