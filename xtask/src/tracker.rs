//! No file cites a tracker's issue or pull request by its number (RULES.md
//! R-DOC-11). An issue is the tracker's history, and the repository stands
//! on its own, so a comment, document, test or mutation list says what it
//! rests on in its own words or by a decision of RULES.md. Every file Git
//! tracks is searched, but the standards' texts and the vendored sources
//! of others, whose words are not the project's.

use std::path::Path;

use crate::command;
use crate::error::{Error, Result};

/// The words a citation of the tracker begins with, lowercase. They are
/// built from parts, so this file holds no citation of its own.
const ISSUE: &str = concat!("iss", "ue");
const HOSTED_ISSUE: &str = concat!("github ", "iss", "ue");
const PULL_REQUEST: &str = concat!("pull ", "request");
/// A pull request's short name, matched as written, before its `#`.
const PR: &str = concat!("P", "R");
/// The paths Git tracks that hold others' words, the standards' texts and
/// the vendored C allocator.
const STANDARD_TEXT: &str = ".txt";
const VENDORED: &str = "jemalloc/vendor/";

/// Checks that no file Git tracks cites an issue or a pull request by number.
pub fn check(root: &Path) -> Result<()> {
    let listed = command::tool_output(root, Path::new(crate::GIT), &["ls-files", "-z"])?;
    let tracked: Vec<String> = listed
        .split('\0')
        .filter(|f| !f.is_empty() && !f.ends_with(STANDARD_TEXT) && !f.starts_with(VENDORED))
        .map(str::to_owned)
        .collect();
    check_files(root, &tracked)
}

/// Checks each of `tracked`, relative to `root`. A file that is not UTF-8
/// text, an image or an icon, holds no prose and is passed over.
fn check_files(root: &Path, tracked: &[String]) -> Result<()> {
    let mut problems = Vec::new();
    let mut searched = 0_usize;
    for file in tracked {
        let Ok(text) = std::fs::read_to_string(root.join(file)) else { continue };
        searched = searched.saturating_add(1);
        problems.extend(citations(&text).into_iter().map(|line| format!("R-DOC-11: {file}:{line} cites an issue or a pull request")));
    }
    if problems.is_empty() {
        println!("tracker citations: ok ({searched} files searched)");
        Ok(())
    } else {
        Err(Error::new(problems.join("\n")))
    }
}

/// The lines of `text`, numbered from 1, that cite the tracker.
fn citations(text: &str) -> Vec<usize> {
    (1..).zip(text.lines()).filter(|(_, line)| cites(line)).map(|(n, _)| n).collect()
}

/// Whether `line` cites the tracker. "Issue" or "issues" as a word followed
/// by a number, with a space or a `#` between, does, and so do "GitHub
/// issue", "pull request" followed so by a number, and `PR #` and a digit.
/// A Unicode report's number, as in "UAX #15", follows none of these.
fn cites(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains(HOSTED_ISSUE) || numbered(&lower, ISSUE, true) || numbered(&lower, PULL_REQUEST, true) || numbered(line, PR, false)
}

/// Whether `word` begins a word of `line` and is followed by a number, after
/// an optional plural `s` if `plural`, then an optional space and an
/// optional `#`. A short `word` needs the `#`, as "PR 2" may be prose.
fn numbered(line: &str, word: &str, plural: bool) -> bool {
    line.match_indices(word).any(|(at, _)| {
        let starts_word = line.get(..at).and_then(|before| before.chars().next_back()).is_none_or(|c| !c.is_ascii_alphanumeric());
        let mut rest = line.get(at.saturating_add(word.len())..).unwrap_or_default();
        if plural {
            rest = rest.strip_prefix('s').unwrap_or(rest);
        }
        rest = rest.strip_prefix(' ').unwrap_or(rest);
        let hashed = rest.strip_prefix('#');
        if !plural && hashed.is_none() {
            return false;
        }
        starts_word && hashed.unwrap_or(rest).starts_with(|c: char| c.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files;

    /// Verifies: [TOOL] R-DOC-11 a citation of an issue by number, with or
    /// without a space or a `#`, plural, capitalized or possessive, of one
    /// on the hosted tracker, of a pull request, and of the short name and
    /// `#` is found by its line;
    /// a Unicode report's number, a word that holds the letters, an issue
    /// with no number and a bare short name are not.
    #[test]
    fn citations_of_the_tracker_are_found() {
        let text = format!(
            "a\n{ISSUE} 84's design\n{ISSUE}#9\nsee {ISSUE}s 74\nThe {}\n{} #12 merged\nsee {PR} #3\nIssue 1\n",
            HOSTED_ISSUE.replace('g', "G"),
            PULL_REQUEST
        );
        assert_eq!(citations(&text), vec![2, 3, 4, 5, 6, 7, 8]);
        let clean = format!("UAX #15 and UTS #18\nt{ISSUE} 5\nan {ISSUE} with no number\n{PR} 2 of them\n{PULL_REQUEST}s are checked\n");
        assert_eq!(citations(&clean), Vec::<usize>::new());
    }

    /// Verifies: [TOOL] R-DOC-11 the check fails of a file that cites an
    /// issue, naming the file and line, passes over a file that is not
    /// text, and passes of the same files once the citation is gone.
    #[test]
    fn a_tree_with_a_citation_fails() {
        let root = std::env::temp_dir().join(format!("xtask-tracker-{}", std::process::id()));
        let page = root.join(files::MANUAL_DIR).join("page.md");
        std::fs::create_dir_all(root.join(files::MANUAL_DIR)).unwrap();
        std::fs::write(root.join("icon.png"), [0xff_u8, 0xfe, 0x00]).unwrap();
        std::fs::write(&page, format!("text\nas {ISSUE} 79 says\n")).unwrap();
        let tracked = ["doc/page.md".to_owned(), "icon.png".to_owned()];
        let error = check_files(&root, &tracked).unwrap_err().to_string();
        assert!(error.contains("doc/page.md:2"), "{error}");
        std::fs::write(&page, "text\n").unwrap();
        assert!(check_files(&root, &tracked).is_ok());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
