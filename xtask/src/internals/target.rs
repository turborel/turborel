//! The text each kind of row of the Internals volume's map seals (RULES.md
//! R-DOC-10), read from the tree as it stands, with no history and no git.
//!
//! | Kind | Target | Text |
//! |---|---|---|
//! | chapter | `-` | the chapter's file |
//! | decision | `D25` | RULES.md from `#### D25.` up to the next heading |
//! | rule | `R-ERR-4` | the rule's row of its table in RULES.md |
//! | item | `src/log.rs#Log` | the item, as `rust.rs` reads it |
//! | tree | `src/disk` | the sorted names of the directories and `.rs` files in it |
//! | members | `Cargo.toml` | the workspace's members, sorted |
//!
//! Runs of white space become one space, so rewrapping a paragraph or a
//! file checked out with other line ends changes no seal.

use std::fs;
use std::path::Path;

use super::map::Kind;
use super::prose::FENCE;
use super::{VOLUME_DIR, chapter_file, rust};
use crate::files::RUST_EXTENSION;

/// The file of the decisions and the rules.
pub const RULES_FILE: &str = "RULES.md";
/// What starts a decision's heading, before its number.
const DECISION_HEADING: &str = "#### D";
/// What starts any heading.
const HEADING: &str = "#";
/// The first word of a withdrawn decision's title.
const WITHDRAWN: &str = "Withdrawn";
/// What starts a row of a table.
const TABLE_ROW: &str = "| ";
/// What separates an item's file from its name in a target.
const ITEM_SEPARATOR: char = '#';
/// The key the workspace's member list is under.
const MEMBERS_KEY: &str = "members";

/// The normalized text of `target` of the kind `kind`, or why it is missing.
pub fn text(root: &Path, kind: Kind, target: &str) -> Result<String, String> {
    match kind {
        Kind::Chapter => read(root, &format!("{VOLUME_DIR}/{}", chapter_file(target))).map(|text| normalized(&text)),
        Kind::Decision => decision(&read(root, RULES_FILE)?, target),
        Kind::Rule => rule(&read(root, RULES_FILE)?, target),
        Kind::Item => item(root, target),
        Kind::Tree => tree(root, target),
        Kind::Members => members(&read(root, target)?, target),
    }
}

fn read(root: &Path, file: &str) -> Result<String, String> {
    fs::read_to_string(root.join(file)).map_err(|e| format!("{file} cannot be read ({e})"))
}

/// `text` with every run of white space made one space.
pub fn normalized(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The decision `target`, `D` and its number: its heading and its text.
fn decision(rules: &str, target: &str) -> Result<String, String> {
    let number = target.strip_prefix('D').filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    let number = number.ok_or_else(|| format!("{target} is not a decision's number, D and digits"))?;
    let heading = format!("{DECISION_HEADING}{number}.");
    let found = sections(rules, &heading);
    let [section] = found.as_slice() else {
        return Err(if found.is_empty() {
            format!("{target} is not in {RULES_FILE}")
        } else {
            format!("{target} has {} headings in {RULES_FILE}", found.len())
        });
    };
    let title = section.first().and_then(|line| line.get(heading.len()..)).unwrap_or_default();
    if title.trim_start().starts_with(WITHDRAWN) {
        return Err(format!("{target} is withdrawn"));
    }
    Ok(normalized(&section.join("\n")))
}

/// The lines of each section of `text` whose heading starts `heading`, up
/// to the next heading. A `#` within a fenced block of code starts no
/// heading, so a decision's sketch is part of it.
fn sections<'a>(text: &'a str, heading: &str) -> Vec<Vec<&'a str>> {
    let mut found = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    let mut fenced = false;
    for line in text.lines() {
        let fence = line.trim_start().starts_with(FENCE);
        if !fenced && !fence && line.starts_with(HEADING) {
            found.extend(current.take());
            current = line.starts_with(heading).then(Vec::new);
        }
        if let Some(lines) = current.as_mut() {
            lines.push(line);
        }
        fenced ^= fence;
    }
    found.extend(current);
    found
}

/// The row of the rule `target` in its table.
fn rule(rules: &str, target: &str) -> Result<String, String> {
    let start = format!("{TABLE_ROW}{target} |");
    let rows: Vec<&str> = rules.lines().filter(|line| line.starts_with(&start)).collect();
    match rows.as_slice() {
        [row] => Ok(normalized(row)),
        [] => Err(format!("{target} is not a rule of {RULES_FILE}")),
        _ => Err(format!("{target} has {} rows in {RULES_FILE}", rows.len())),
    }
}

/// The item `target`, a file and a name apart by `#`.
fn item(root: &Path, target: &str) -> Result<String, String> {
    let (file, name) = target.split_once(ITEM_SEPARATOR).ok_or_else(|| format!("{target} is not a file and an item apart by `#`"))?;
    let source = read(root, file)?;
    rust::item(&source, name).map_err(|why| format!("{file} {why}"))?.ok_or_else(|| format!("{name} is not declared in {file}"))
}

/// The sorted names of the directories and Rust files directly in `target`.
fn tree(root: &Path, target: &str) -> Result<String, String> {
    let listing_error = |e: std::io::Error| format!("the directory {target} cannot be listed ({e})");
    let mut names = Vec::new();
    for entry in fs::read_dir(root.join(target)).map_err(listing_error)? {
        let path = entry.map_err(listing_error)?.path();
        let rust_file = path.is_file() && path.extension().is_some_and(|e| e == RUST_EXTENSION);
        if let (true, Some(name)) = (path.is_dir() || rust_file, path.file_name()) {
            names.push(name.to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names.join(" "))
}

/// The workspace's members, sorted, from the manifest `manifest`.
fn members(manifest: &str, target: &str) -> Result<String, String> {
    let after_key = manifest.lines().skip_while(|line| line.split('=').next().is_none_or(|key| key.trim() != MEMBERS_KEY));
    let mut list = String::new();
    for line in after_key {
        // A TOML comment runs from `#` to the line's end; no member's path
        // holds one.
        let line = line.split('#').next().unwrap_or_default();
        list.push_str(line);
        if line.contains(']') {
            break;
        }
    }
    let inside = list.split_once('[').and_then(|(_, rest)| rest.split_once(']')).map(|(inside, _)| inside);
    let inside = inside.ok_or_else(|| format!("{target} has no `{MEMBERS_KEY} = [...]` list"))?;
    let mut names: Vec<&str> = inside.split(',').map(|name| name.trim().trim_matches('"')).filter(|name| !name.is_empty()).collect();
    names.sort_unstable();
    Ok(names.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: &str = "# Rules\n\n#### D25. One log\n\nA database keeps\none log.\n\n```text\n# not a heading\n```\n\nIt commits there.\n\n\
                         #### D26. Withdrawn: a second log\n\nGone.\n\n## 3. Code rules\n\n| ID | Rule | Checked by |\n|---|---|---|\n\
                         | R-ERR-4 | A guard **shall** be scoped. | review |\n| R-ERR-40 | Another. | review |\n";

    /// Verifies: [TOOL] R-DOC-10 a decision is its heading and text up to
    /// the next heading, its fenced block among them, where a `#` ends
    /// nothing, with white space normalized; a rule is its table row alone, not a longer
    /// number's.
    #[test]
    fn decisions_and_rules_are_read_from_their_text() {
        assert_eq!(
            decision(RULES, "D25").unwrap(),
            "#### D25. One log A database keeps one log. ```text # not a heading ``` It commits there."
        );
        let rewrapped = RULES.replace("keeps\none", "keeps one");
        assert_eq!(decision(&rewrapped, "D25").unwrap(), decision(RULES, "D25").unwrap());
        assert_eq!(rule(RULES, "R-ERR-4").unwrap(), "| R-ERR-4 | A guard **shall** be scoped. | review |");
    }

    /// Verifies: [TOOL] R-DOC-10 rule 3, a target that is missing is refused:
    /// a decision not there, one withdrawn, one with two headings, a number
    /// that is not one, and a rule not there.
    #[test]
    fn missing_decisions_and_rules_are_refused() {
        assert!(decision(RULES, "D27").unwrap_err().contains("is not in"));
        assert!(decision(RULES, "D26").unwrap_err().contains("withdrawn"));
        let twice = format!("{RULES}#### D25. Again\n");
        assert!(decision(&twice, "D25").unwrap_err().contains("2 headings"));
        assert!(decision(RULES, "D2x").is_err());
        assert!(rule(RULES, "R-ERR-5").unwrap_err().contains("is not a rule"));
    }

    /// Verifies: [TOOL] R-DOC-10 the workspace's members are its list, sorted,
    /// over one line or many, and a manifest without one is refused.
    #[test]
    fn members_are_the_sorted_list() {
        let manifest = "[workspace]\nmembers = [\n    \"xtask\",\n    \"client\", # the client\n]\nresolver = \"2\"\n";
        assert_eq!(members(manifest, "Cargo.toml").unwrap(), "client xtask");
        assert_eq!(members("[workspace]\nmembers = [\"b\", \"a\"]\n", "Cargo.toml").unwrap(), "a b");
        assert!(members("[package]\nname = \"x\"\n", "Cargo.toml").is_err());
    }
}
