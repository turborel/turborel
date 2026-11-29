//! RULES.md R-DOC-10: Volume VI of the manual, Internals (`doc/internals/`),
//! stays true to what it rests on.
//!
//! Each chapter is mapped in `doc/internals/map.tsv` to the decisions, rules,
//! items and module trees it rests on. A row holds a seal, the CRC-64/XZ of
//! its target's text as the chapter last agreed with it. The check recomputes
//! every seal from the tree, so it needs no history, no git and no network,
//! and runs alike in the pre-commit hook, on every platform of CI and on a
//! shallow clone. A target that moved fails it until the chapter is brought
//! true and resealed, or the change is declared to leave the chapter true.
//!
//! It refuses six things. (1) A map that is malformed, unsorted or has a row
//! twice. (2) A chapter the volume's README lists with no `chapter` row or no
//! other row, or a row of a chapter that does not exist. (3) A target that is
//! missing. (4) A seal that differs from its target's text. (5) A decision or
//! rule a chapter cites that its rows do not map. (6) Running prose that
//! breaks the volume's house style (`prose.rs`).
//!
//! The check cannot tell whether a chapter is true. It tells that something a
//! chapter rests on moved since a person last looked, and review does the
//! rest.

mod crc;
mod map;
mod prose;
mod rust;
mod target;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::error::{Error, Result};
use map::{Kind, Row};

/// The volume's directory, relative to the workspace root.
pub const VOLUME_DIR: &str = "doc/internals";
/// The volume's front page, which lists its chapters.
const README: &str = "README.md";
/// The front page's name, as a link to a chapter is written without `.md`.
const README_NAME: &str = "README";
/// What a link's target follows in Markdown.
const LINK_TARGET: &str = "](";
/// How `--show` tells a target's kind by its form: a rule's prefix, a
/// decision's, what parts an item's file from its name, and the manifest.
const RULE_PREFIX: &str = "R-";
const DECISION_PREFIX: char = 'D';
const ITEM_SEPARATOR: char = '#';
const MANIFEST: &str = "Cargo.toml";
/// The map's file name, in `VOLUME_DIR`.
const MAP: &str = "map.tsv";
/// The extension of a chapter's file.
const CHAPTER_EXTENSION: &str = ".md";
/// The command's options, after `cargo xtask internals`.
pub const SEAL: &str = "--seal";
pub const UNAFFECTED: &str = "--unaffected";
pub const SHOW: &str = "--show";
/// What a refusal begins with, the rule it keeps.
const RULE: &str = "R-DOC-10";

/// The file of the chapter `chapter`, in `VOLUME_DIR`.
pub fn chapter_file(chapter: &str) -> String {
    format!("{chapter}{CHAPTER_EXTENSION}")
}

/// Runs `cargo xtask internals` with the options `args`.
pub fn run(root: &Path, args: &[&str]) -> Result<()> {
    match args {
        [] => check(root),
        [SEAL] => seal(root),
        [SEAL, UNAFFECTED, chapter, reason] => unaffected(root, chapter, reason),
        [SHOW, name] => show(root, name),
        _ => Err(Error::new(format!("usage: cargo xtask internals [{SEAL} | {SEAL} {UNAFFECTED} CHAPTER \"REASON\" | {SHOW} TARGET]"))),
    }
}

/// Checks the volume against the tree, failing on any of the six refusals.
pub fn check(root: &Path) -> Result<()> {
    let rows = read_map(root)?;
    let mut problems: Vec<String> = map::order(&rows).into_iter().map(|why| format!("{RULE}: {VOLUME_DIR}/{MAP}: {why}")).collect();
    problems.extend(coverage(root, &rows)?);
    for row in &rows {
        problems.extend(stale(root, row).err());
    }
    for chapter in chapters_of(&rows) {
        if let Some(text) = chapter_text(root, &chapter) {
            problems.extend(prose_problems(&chapter, &text, &rows));
        }
    }
    if problems.is_empty() {
        println!("internals volume: ok ({} chapters, {} rows)", chapters_of(&rows).len(), rows.len());
        Ok(())
    } else {
        Err(Error::new(problems.join("\n")))
    }
}

/// The map's rows, or why its form is wrong (refusal 1).
fn read_map(root: &Path) -> Result<Vec<Row>> {
    let file = format!("{VOLUME_DIR}/{MAP}");
    let text = fs::read_to_string(root.join(&file)).map_err(|e| Error::new(format!("{RULE}: {file} cannot be read ({e})")))?;
    map::parse(&text)
        .map_err(|problems| Error::new(problems.iter().map(|why| format!("{RULE}: {file}: {why}")).collect::<Vec<_>>().join("\n")))
}

/// The chapters the README lists: the `.md` files it links to beside it.
fn listed(root: &Path) -> Result<Vec<String>> {
    let file = format!("{VOLUME_DIR}/{README}");
    let text = fs::read_to_string(root.join(&file)).map_err(|e| Error::new(format!("{RULE}: {file} cannot be read ({e})")))?;
    Ok(links(&text))
}

/// The chapters `readme` links to: targets in the same directory, ending `.md`.
fn links(readme: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = readme;
    while let Some((_, after)) = rest.split_once(LINK_TARGET) {
        let (link, tail) = after.split_once(')').unwrap_or((after, ""));
        let chapter = link.strip_suffix(CHAPTER_EXTENSION).filter(|name| !name.is_empty() && !name.contains('/') && *name != README_NAME);
        found.extend(chapter.map(str::to_owned));
        rest = tail;
    }
    found
}

/// Each chapter the rows name, once, in order.
fn chapters_of(rows: &[Row]) -> BTreeSet<String> {
    rows.iter().map(|row| row.chapter.clone()).collect()
}

/// What refusal 2 finds: listed chapters unmapped, and rows of chapters that
/// do not exist.
fn coverage(root: &Path, rows: &[Row]) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    for chapter in listed(root)? {
        let mapped =
            |kind_is_chapter: bool| rows.iter().any(|row| row.chapter == chapter && (row.kind == Kind::Chapter) == kind_is_chapter);
        if !mapped(true) || !mapped(false) {
            problems.push(format!(
                "{RULE}: {chapter} is listed in {VOLUME_DIR}/{README} but has no `chapter` row, or no row of what it rests on"
            ));
        }
    }
    for chapter in chapters_of(rows) {
        if !root.join(VOLUME_DIR).join(chapter_file(&chapter)).is_file() {
            problems.push(format!(
                "{RULE}: {VOLUME_DIR}/{MAP} maps the chapter {chapter}, but {VOLUME_DIR}/{} does not exist",
                chapter_file(&chapter)
            ));
        }
    }
    Ok(problems)
}

/// Nothing if `row`'s seal is its target's, else why it differs (refusal 4)
/// or cannot be made (refusal 3).
fn stale(root: &Path, row: &Row) -> std::result::Result<(), String> {
    let name = format!("{} {} {}", row.chapter, row.kind.name(), row.target);
    let seal = row_seal(root, row).map_err(|why| format!("{RULE}: {name}: {why}"))?;
    if seal == row.seal {
        return Ok(());
    }
    let what = if row.seal.is_empty() { "has no seal yet" } else { "has changed since the chapter was sealed" };
    Err(format!(
        "{RULE}: {name} {what}. Bring {} true and run `cargo xtask internals {SEAL}`, or declare it unaffected with \
         `cargo xtask internals {SEAL} {UNAFFECTED} {} \"REASON\"`",
        chapter_file(&row.chapter),
        row.chapter
    ))
}

/// The seal of `row`'s target as it stands. A `chapter` row's target is the
/// chapter itself.
fn row_seal(root: &Path, row: &Row) -> std::result::Result<String, String> {
    let name = if row.kind == Kind::Chapter { &row.chapter } else { &row.target };
    target::text(root, row.kind, name).map(|text| seal_of(&text))
}

/// The seal of the normalized text `text`: sixteen lower-case hex digits.
fn seal_of(text: &str) -> String {
    format!("{:016x}", crc::crc64_xz(text.as_bytes()))
}

fn chapter_text(root: &Path, chapter: &str) -> Option<String> {
    fs::read_to_string(root.join(VOLUME_DIR).join(chapter_file(chapter))).ok()
}

/// What refusals 5 and 6 find in the chapter `chapter`, of text `text`.
fn prose_problems(chapter: &str, text: &str, rows: &[Row]) -> Vec<String> {
    let file = format!("{VOLUME_DIR}/{}", chapter_file(chapter));
    let mapped: BTreeSet<(Kind, &str)> =
        rows.iter().filter(|row| row.chapter == chapter).map(|row| (row.kind, row.target.as_str())).collect();
    let mut problems: Vec<String> = prose::citations(text)
        .into_iter()
        .filter(|(kind, name)| !mapped.contains(&(*kind, name.as_str())))
        .map(|(kind, name)| {
            format!("{RULE}: {file} cites {name}, which its rows do not map; add the row `{chapter} {} {name}`", kind.name())
        })
        .collect();
    problems.extend(prose::style(text).into_iter().map(|why| format!("{RULE}: {file}: {why}")));
    problems
}

/// `--seal`: writes each empty or stale seal of each chapter that was edited,
/// whose own `chapter` row is stale too. A chapter with stale targets and an
/// unchanged text is refused, by name.
fn seal(root: &Path) -> Result<()> {
    let mut rows = rows_to_seal(root)?;
    let edited = edited_chapters(root, &rows);
    let mut refused = BTreeSet::new();
    let mut sealed = 0_usize;
    for row in &mut rows {
        let Some(now) = fresh_seal(root, row)? else { continue };
        if edited.contains(&row.chapter) {
            row.seal = now;
            row.note.clear();
            sealed = sealed.saturating_add(1);
        } else {
            refused.insert(row.chapter.clone());
        }
    }
    if !refused.is_empty() {
        let names: Vec<String> = refused.into_iter().collect();
        return Err(Error::new(format!(
            "{RULE}: what {} rest on changed, but the text did not. Bring each true, or declare it unaffected with \
             `cargo xtask internals {SEAL} {UNAFFECTED} CHAPTER \"REASON\"`",
            names.join(", ")
        )));
    }
    write_map(root, &rows)?;
    println!("internals volume: {sealed} seals written");
    Ok(())
}

/// The map's rows for sealing: their order is mended, but a row twice is
/// refused, since which of the two is meant cannot be known.
fn rows_to_seal(root: &Path) -> Result<Vec<Row>> {
    let rows = read_map(root)?;
    let twice = map::duplicates(&rows);
    if twice.is_empty() { Ok(rows) } else { Err(Error::new(format!("{RULE}: {}", twice.join("\n")))) }
}

/// The chapters whose own `chapter` row is stale: those edited since sealed.
fn edited_chapters(root: &Path, rows: &[Row]) -> BTreeSet<String> {
    rows.iter().filter(|row| row.kind == Kind::Chapter && stale(root, row).is_err()).map(|row| row.chapter.clone()).collect()
}

/// The seal `row` should have if its own differs, `None` if it is fresh, or
/// the error of a target that is missing.
fn fresh_seal(root: &Path, row: &Row) -> Result<Option<String>> {
    let now =
        row_seal(root, row).map_err(|why| Error::new(format!("{RULE}: {} {} {}: {why}", row.chapter, row.kind.name(), row.target)))?;
    Ok((now != row.seal).then_some(now))
}

/// `--seal --unaffected CHAPTER REASON`: reseals the chapter's stale rows of
/// targets, unedited, writing `reason` as their note.
fn unaffected(root: &Path, chapter: &str, reason: &str) -> Result<()> {
    let reason = reason.trim();
    if reason.is_empty() || reason.contains(['\t', '\n', '\r']) {
        return Err(Error::new(format!("{RULE}: {UNAFFECTED} needs a reason, on one line with no tab, saying why {chapter} stays true")));
    }
    let mut rows = rows_to_seal(root)?;
    if !rows.iter().any(|row| row.chapter == chapter) {
        return Err(Error::new(format!("{RULE}: {VOLUME_DIR}/{MAP} has no rows of the chapter {chapter}")));
    }
    if edited_chapters(root, &rows).contains(chapter) {
        return Err(Error::new(format!("{RULE}: {chapter} was edited since it was sealed; seal it with `cargo xtask internals {SEAL}`")));
    }
    let mut sealed = 0_usize;
    for row in rows.iter_mut().filter(|row| row.chapter == chapter && row.kind != Kind::Chapter) {
        if let Some(now) = fresh_seal(root, row)? {
            row.seal = now;
            reason.clone_into(&mut row.note);
            sealed = sealed.saturating_add(1);
        }
    }
    if sealed == 0 {
        return Err(Error::new(format!("{RULE}: nothing {chapter} rests on has changed, so there is nothing to declare")));
    }
    write_map(root, &rows)?;
    println!("internals volume: {sealed} seals of {chapter} written, declared unaffected");
    Ok(())
}

fn write_map(root: &Path, rows: &[Row]) -> Result<()> {
    let file = format!("{VOLUME_DIR}/{MAP}");
    fs::write(root.join(&file), map::render(rows)).map_err(|e| Error::new(format!("cannot write {file}: {e}")))
}

/// `--show TARGET`: prints the normalized text a target is sealed by, so a
/// writer can compare it with what a chapter says. The kind is told by the
/// target's form.
fn show(root: &Path, name: &str) -> Result<()> {
    let kind = if name.starts_with(RULE_PREFIX) {
        Kind::Rule
    } else if name.strip_prefix(DECISION_PREFIX).is_some_and(|n| n.chars().all(|c| c.is_ascii_digit())) {
        Kind::Decision
    } else if name.contains(ITEM_SEPARATOR) {
        Kind::Item
    } else if Path::new(name).file_name().is_some_and(|file| file == MANIFEST) {
        Kind::Members
    } else if root.join(name).is_dir() {
        Kind::Tree
    } else {
        Kind::Chapter
    };
    let text = target::text(root, kind, name).map_err(Error::new)?;
    println!("{} {name} {}\n{text}", kind.name(), seal_of(&text));
    Ok(())
}
