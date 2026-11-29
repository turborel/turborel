//! The check of the Internals volume over whole trees (RULES.md R-DOC-10):
//! the refusals that need the README, the map, the chapters and their
//! targets together, and the commands that write seals.

use std::fs;
use std::path::PathBuf;

use super::*;

const RULES: &str = "# Rules\n\n#### D25. One log\n\nA database keeps one log.\n\n#### D26. Two logs\n\nNever.\n\n\
                     | R-ERR-4 | A guard is scoped. | review |\n";
const LOG: &str = "//! The log.\n\n/// A log.\npub trait Log {\n    fn append(&mut self, record: &[u8]);\n}\n";
const CHAPTER: &str = "# The Log and Recovery\n\n## One log\n\nA database keeps one log (D25). Each engine writes to it.\n";
const README_TEXT: &str = "# Volume VI\n\nThe chapters.\n\n1. [The Log and Recovery](08-log.md)\n";
const ROWS: &str = "08-log\tchapter\t-\t\t\n08-log\tdecision\tD25\t\t\n08-log\titem\tsrc/log.rs#Log\t\t\n08-log\ttree\tsrc/disk\t\t\n";

/// A tree of its own for one test, with a volume of one chapter whose rows
/// have no seals yet, removed when the test ends.
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Tree {
        let root = std::env::temp_dir().join(format!("xtask-internals-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(VOLUME_DIR)).unwrap();
        fs::create_dir_all(root.join("src/disk")).unwrap();
        let tree = Tree(root);
        tree.write("RULES.md", RULES);
        tree.write("src/log.rs", LOG);
        tree.write("src/disk/pages.rs", "");
        tree.write(&format!("{VOLUME_DIR}/{README}"), README_TEXT);
        tree.write(&format!("{VOLUME_DIR}/08-log.md"), CHAPTER);
        tree.map(ROWS);
        tree
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.0.join(file), text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.0.join(file)).unwrap()
    }

    fn map(&self, rows: &str) {
        self.write(&format!("{VOLUME_DIR}/{MAP}"), &format!("{}\n{}\n{rows}", map::HEADER, map::COLUMNS));
    }

    /// Edits `file`, replacing `from`, which it must hold, by `to`.
    fn edit(&self, file: &str, from: &str, to: &str) {
        let text = self.read(file);
        assert!(text.contains(from), "{file} lacks {from}");
        self.write(file, &text.replace(from, to));
    }

    /// What the check refuses, or nothing.
    fn refusals(&self) -> String {
        match check(&self.0) {
            Ok(()) => String::new(),
            Err(e) => e.to_string(),
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Verifies: [TOOL] R-DOC-10 an empty volume, a README listing no chapter
/// and a map of no rows, passes, and a volume without its map fails.
#[test]
fn an_empty_volume_passes() {
    let tree = Tree::new("empty");
    fs::remove_file(tree.0.join(VOLUME_DIR).join("08-log.md")).unwrap();
    tree.write(&format!("{VOLUME_DIR}/{README}"), "# Volume VI\n\nNo chapters yet.\n");
    tree.map("");
    assert_eq!(tree.refusals(), "");
    fs::remove_file(tree.0.join(VOLUME_DIR).join(MAP)).unwrap();
    assert!(tree.refusals().contains("cannot be read"));
}

/// Verifies: [TOOL] R-DOC-10 refusal 4, a seal not yet written fails, a
/// sealed volume passes, a provided method added changes nothing, and a
/// required method or a decision's text changed fails, naming the chapter,
/// the target and the two ways out.
#[test]
fn a_moved_target_fails_until_resealed() {
    let tree = Tree::new("moved");
    assert!(tree.refusals().contains("08-log decision D25 has no seal yet"), "{}", tree.refusals());
    seal(&tree.0).unwrap();
    assert_eq!(tree.refusals(), "");
    tree.edit("src/log.rs", "    fn append", "    fn fast(&self) -> usize { 0 }\n    fn append");
    assert_eq!(tree.refusals(), "", "a provided method is no change to the contract");
    tree.edit("src/log.rs", "record: &[u8]", "record: &[u8], lsn: u64");
    let refused = tree.refusals();
    assert!(refused.contains("08-log item src/log.rs#Log has changed since the chapter was sealed"), "{refused}");
    assert!(refused.contains(&format!("{SEAL} {UNAFFECTED} 08-log")), "{refused}");
    assert!(seal(&tree.0).is_err(), "a chapter left unedited is not resealed");
    tree.edit(&format!("{VOLUME_DIR}/08-log.md"), "Each engine", "Every engine");
    seal(&tree.0).unwrap();
    assert_eq!(tree.refusals(), "");
    tree.edit("RULES.md", "keeps one log", "keeps a single log");
    assert!(tree.refusals().contains("08-log decision D25 has changed"), "{}", tree.refusals());
}

/// Verifies: [TOOL] R-DOC-10 `--seal` refuses a chapter whose targets moved
/// and whose text did not; `--unaffected` refuses an empty reason, a chapter
/// with no rows, an edited chapter and a chapter with nothing moved, and
/// otherwise reseals with its reason as the note, which an edit's sealing
/// clears.
#[test]
fn unaffected_declares_a_chapter_true() {
    let tree = Tree::new("unaffected");
    seal(&tree.0).unwrap();
    assert!(unaffected(&tree.0, "08-log", "nothing moved").unwrap_err().to_string().contains("nothing"));
    tree.edit("RULES.md", "keeps one log", "keeps a single log");
    assert!(seal(&tree.0).unwrap_err().to_string().contains("what 08-log rest on changed, but the text did not"));
    assert!(unaffected(&tree.0, "08-log", "  ").is_err());
    assert!(unaffected(&tree.0, "08-log", "a\tb").is_err());
    assert!(unaffected(&tree.0, "09-storage", "a reason").unwrap_err().to_string().contains("no rows"));
    unaffected(&tree.0, "08-log", "the decision is reworded alone").unwrap();
    assert_eq!(tree.refusals(), "");
    assert!(
        tree.read(&format!("{VOLUME_DIR}/{MAP}")).contains("08-log\tdecision\tD25\t")
            && tree.read(&format!("{VOLUME_DIR}/{MAP}")).contains("\tthe decision is reworded alone\n")
    );
    tree.edit("RULES.md", "a single log", "one log");
    tree.edit(&format!("{VOLUME_DIR}/08-log.md"), "Each engine", "Every engine");
    assert!(unaffected(&tree.0, "08-log", "a reason").unwrap_err().to_string().contains("was edited"));
    seal(&tree.0).unwrap();
    assert!(!tree.read(&format!("{VOLUME_DIR}/{MAP}")).contains("reworded"), "an edit's sealing clears the note");
}

/// Verifies: [TOOL] R-DOC-10 refusal 2, a chapter the README lists with no
/// rows, or with a `chapter` row alone, fails, and so does a row of a
/// chapter whose file does not exist.
#[test]
fn listed_chapters_are_mapped_and_mapped_chapters_exist() {
    let tree = Tree::new("listed");
    seal(&tree.0).unwrap();
    tree.write(&format!("{VOLUME_DIR}/09-storage.md"), "# Storage\n\nPages.\n");
    tree.edit(&format!("{VOLUME_DIR}/{README}"), "(08-log.md)\n", "(08-log.md)\n2. [Storage](09-storage.md)\n");
    assert!(tree.refusals().contains("09-storage is listed"), "{}", tree.refusals());
    let rows = tree.read(&format!("{VOLUME_DIR}/{MAP}"));
    tree.write(&format!("{VOLUME_DIR}/{MAP}"), &format!("{rows}09-storage\tchapter\t-\t\t\n"));
    seal(&tree.0).unwrap();
    assert!(tree.refusals().contains("09-storage is listed"), "a chapter row alone maps nothing");
    tree.edit(&format!("{VOLUME_DIR}/{MAP}"), "09-storage\tchapter", "07-txn\tchapter");
    assert!(tree.refusals().contains("maps the chapter 07-txn, but doc/internals/07-txn.md does not exist"), "{}", tree.refusals());
}

/// Verifies: [TOOL] R-DOC-10 refusal 3, a target that is missing fails: a
/// decision not in RULES.md, an item not declared, a file that is not there
/// and a directory that is not there.
#[test]
fn missing_targets_are_refused() {
    let tree = Tree::new("missing");
    tree.map("08-log\tchapter\t-\t\t\n08-log\tdecision\tD25\t\t\n08-log\tdecision\tD99\t\t\n08-log\titem\tsrc/gone.rs#Log\t\t\n08-log\titem\tsrc/log.rs#Gone\t\t\n08-log\ttree\tsrc/gone\t\t\n");
    let refused = tree.refusals();
    assert!(refused.contains("D99: D99 is not in RULES.md"), "{refused}");
    assert!(refused.contains("src/gone.rs cannot be read"), "{refused}");
    assert!(refused.contains("Gone is not declared in src/log.rs"), "{refused}");
    assert!(refused.contains("the directory src/gone cannot be listed"), "{refused}");
    assert!(seal(&tree.0).is_err(), "a missing target is never sealed");
}

/// Verifies: [TOOL] R-DOC-10 refusals 5 and 6 over a tree: a decision and a
/// rule cited but not mapped fail, naming the row to add, and so does a
/// colon in the chapter's prose, by file and line.
#[test]
fn unmapped_citations_and_style_fail() {
    let tree = Tree::new("prose");
    tree.edit(&format!("{VOLUME_DIR}/08-log.md"), "writes to it.", "writes to it (D26, R-ERR-4).\n\nOne thing: this.");
    seal(&tree.0).unwrap();
    let refused = tree.refusals();
    assert!(refused.contains("cites D26, which its rows do not map; add the row `08-log decision D26`"), "{refused}");
    assert!(refused.contains("cites R-ERR-4"), "{refused}");
    assert!(refused.contains("doc/internals/08-log.md: line 7 has a colon"), "{refused}");
    assert!(!refused.contains("cites D25"), "{refused}");
}

/// Verifies: [TOOL] R-DOC-10 refusal 1 over a tree: an unsorted map fails
/// the check, and `--seal` writes it sorted; a malformed one fails both.
#[test]
fn an_unsorted_map_fails_and_sealing_sorts_it() {
    let tree = Tree::new("unsorted");
    tree.map("08-log\ttree\tsrc/disk\t\t\n08-log\tchapter\t-\t\t\n08-log\tdecision\tD25\t\t\n08-log\titem\tsrc/log.rs#Log\t\t\n");
    assert!(tree.refusals().contains("must come before"), "{}", tree.refusals());
    seal(&tree.0).unwrap();
    assert_eq!(tree.refusals(), "");
    tree.map("08-log\tchapter\n");
    assert!(tree.refusals().contains("fields"));
    assert!(seal(&tree.0).is_err());
}

/// Verifies: [TOOL] R-DOC-10 the chapters are the README's links to `.md`
/// files beside it, not to itself, another directory or a page's anchor.
#[test]
fn chapters_are_the_readmes_links() {
    let readme = "[Front](README.md) [Up](../README.md) 1. [Log](08-log.md) [A part](08-log.md#one) [Site](https://x.org/a.md) 2. [Disk](09-storage.md)";
    assert_eq!(links(readme), vec!["08-log".to_owned(), "09-storage".to_owned()]);
}
