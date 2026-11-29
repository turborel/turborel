//! Unit tests that a full-text index calls no plug-in under a row's lock
//! (RULES.md R-ERR-4, R-TEST-1). A language of the tests stands in for a
//! plug-in, as in `fulltext/text/tests/served.rs`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, Weak};

use super::*;
use crate::fulltext::text::served::{ServedLanguage, register};

/// A language of the tests that cuts words at spaces and stems each to
/// its first letter. Each call notes whether a row lock of `index` is held.
#[derive(Debug, Default)]
struct Watching {
    index: OnceLock<Weak<FullTextIndex>>,
    called: AtomicBool,
    locked: AtomicBool,
}

impl Watching {
    /// Notes a call, and whether a row lock of the index is held, as only
    /// this thread could hold one.
    fn note(&self) {
        self.called.store(true, Ordering::SeqCst);
        let Some(index) = self.index.get().and_then(Weak::upgrade) else { return };
        if index.rows.iter().any(|row| row.try_lock().is_err()) {
            self.locked.store(true, Ordering::SeqCst);
        }
    }
}

impl ServedLanguage for Watching {
    fn base(&self) -> Language {
        Language::English
    }
    fn segments(&self) -> bool {
        true
    }
    fn stems(&self) -> bool {
        true
    }
    fn segment(&self, documents: &[&str]) -> Result<Vec<Vec<(u32, u32)>>> {
        self.note();
        let words = |d: &&str| {
            let mut spans = Vec::new();
            let mut start = None;
            for (at, c) in (0_u32..).zip(d.chars().chain([' '])) {
                match (c == ' ', start) {
                    (true, Some(from)) => {
                        spans.push((from, at.saturating_sub(from)));
                        start = None;
                    }
                    (false, None) => start = Some(at),
                    (true, None) | (false, Some(_)) => {}
                }
            }
            spans
        };
        Ok(documents.iter().map(words).collect())
    }
    fn stem(&self, words: &[&str]) -> Result<Vec<String>> {
        self.note();
        Ok(words.iter().map(|w| w.chars().take(1).collect()).collect())
    }
    fn stop_words(&self) -> Option<&[String]> {
        None
    }
    fn prepare(&self) -> Result<()> {
        Ok(())
    }
}

/// Verifies: [DESIGN] RULES.md R-ERR-4, D38. An index whose language a
/// plug-in serves reads and stems a document before it takes the row's
/// lock, as it writes the document's entries and as it takes them back.
/// The stems it counts are the plug-in's, and every entry goes with the
/// last count.
#[test]
fn a_served_language_is_called_with_no_row_lock_held() {
    let watching = Arc::new(Watching::default());
    let served: Arc<dyn ServedLanguage> = Arc::<Watching>::clone(&watching);
    register("watching_test", "X", &served).unwrap();
    let reading = Reading { language: Language::named("WATCHING_TEST").unwrap(), stop: StopWords::Language };
    let (pool, file) = memory_file(&MemoryBudget::new(MEMORY_POOL_BYTES << 4_i32), "a test").unwrap();
    let index = Arc::new(FullTextIndex::with(BLinkTree::create(pool, file).unwrap(), (reading, Weights::default()), spill(TEST_AREA)));
    watching.index.set(Arc::downgrade(&index)).unwrap();
    let key = doc("apples pie apples");
    index.insert(key.clone(), 1).unwrap();
    index.insert(key.clone(), 1).unwrap();
    assert!(watching.called.load(Ordering::SeqCst), "the plug-in is called");
    assert!(!watching.locked.load(Ordering::SeqCst), "no row lock is held as a document is written");
    let stem = stem_key(b"a", b"apples");
    assert_eq!(index.tree.get(&stem).unwrap().map(|v| keys::count_of(&v).unwrap()), Some(1), "the plug-in's stem");
    index.remove(&key, 1).unwrap();
    index.remove(&key, 1).unwrap();
    assert!(!watching.locked.load(Ordering::SeqCst), "nor as it is taken back");
    assert_eq!(left(&index), Vec::new(), "every entry goes with the last count");
    drop(served);
}
