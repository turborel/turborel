//! The map of the Internals volume, `doc/internals/map.tsv` (RULES.md
//! R-DOC-10). Each row ties a chapter to one thing it rests on, with the
//! seal of that thing's text as the chapter last agreed with it.
//!
//! The file is UTF-8 with lines ending LF. Lines starting `#` are comments.
//! The first other line names the columns, and each row after it has five
//! fields apart by one tab. Rows are sorted by chapter, kind and target,
//! with no two alike, so two branches mapping one target meet on one line.

use std::fmt::Write as _;

/// What starts a comment line.
const COMMENT: &str = "#";
/// The line naming the columns.
pub const COLUMNS: &str = "CHAPTER\tKIND\tTARGET\tSEAL\tNOTE";
/// The comment `--seal` writes above the columns.
pub const HEADER: &str = "# Volume VI's map (RULES.md R-DOC-10). Written by `cargo xtask internals --seal`.";
/// Fields a row has.
const FIELDS: usize = 5;
/// The target of a `chapter` row, which seals the chapter itself.
const NO_TARGET: &str = "-";
/// Hex digits in a seal, for 64 bits.
const SEAL_DIGITS: usize = 16;
/// A carriage return, which a line ending LF never holds.
const CARRIAGE_RETURN: char = '\r';

/// What a row seals, and so how its text is found (see `target.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Chapter,
    Decision,
    Item,
    Members,
    Rule,
    Tree,
}

impl Kind {
    /// Every kind, in the order of its name, which is the order rows sort in.
    const ALL: [Kind; 6] = [Kind::Chapter, Kind::Decision, Kind::Item, Kind::Members, Kind::Rule, Kind::Tree];

    /// The kind's name in the map.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Chapter => "chapter",
            Kind::Decision => "decision",
            Kind::Item => "item",
            Kind::Members => "members",
            Kind::Rule => "rule",
            Kind::Tree => "tree",
        }
    }

    fn parse(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// One row of the map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub chapter: String,
    pub kind: Kind,
    pub target: String,
    /// Sixteen lower-case hex digits, or empty for a row just added by hand.
    pub seal: String,
    /// Empty, or the reason the last `--unaffected` resealing gave.
    pub note: String,
}

impl Row {
    /// What rows sort by, and what no two rows may share.
    pub fn key(&self) -> (&str, Kind, &str) {
        (&self.chapter, self.kind, &self.target)
    }
}

/// The rows of the map text `text`, in the order written, or what is wrong
/// with its form, one line each.
pub fn parse(text: &str) -> Result<Vec<Row>, Vec<String>> {
    let mut problems = Vec::new();
    if text.contains(CARRIAGE_RETURN) {
        problems.push("lines must end LF alone, with no carriage return".to_owned());
    }
    let mut lines = (1_usize..).zip(text.lines()).filter(|(_, line)| !line.starts_with(COMMENT));
    match lines.next() {
        Some((_, COLUMNS)) => {}
        Some((n, _)) => problems.push(format!("line {n} must name the columns, as `{}`", COLUMNS.replace('\t', " TAB "))),
        None => problems.push("the line naming the columns is missing".to_owned()),
    }
    let mut rows = Vec::new();
    for (n, line) in lines {
        match row(line) {
            Ok(parsed) => rows.push(parsed),
            Err(why) => problems.push(format!("line {n} {why}")),
        }
    }
    if problems.is_empty() { Ok(rows) } else { Err(problems) }
}

/// One row, or why `line` is not one.
fn row(line: &str) -> Result<Row, String> {
    let fields: Vec<&str> = line.split('\t').collect();
    let [chapter, kind, target, seal, note] = fields.as_slice() else {
        return Err(format!("has {} fields apart by tabs; a row has {FIELDS}", fields.len()));
    };
    let kind = Kind::parse(kind).ok_or_else(|| format!("names the kind `{kind}`, which is none of {}", kind_names()))?;
    if !is_chapter_name(chapter) {
        return Err(format!("names the chapter `{chapter}`; a chapter is its file's name without `.md`"));
    }
    if target.is_empty() || (kind == Kind::Chapter) != (*target == NO_TARGET) {
        return Err(format!("has the target `{target}`; a chapter row's target is `{NO_TARGET}`, and no other row's is"));
    }
    if !is_seal(seal) {
        return Err(format!("has the seal `{seal}`; a seal is empty or {SEAL_DIGITS} lower-case hex digits"));
    }
    Ok(Row { chapter: (*chapter).to_owned(), kind, target: (*target).to_owned(), seal: (*seal).to_owned(), note: (*note).to_owned() })
}

fn kind_names() -> String {
    Kind::ALL.map(Kind::name).join(", ")
}

/// Whether `name` can be a chapter's file name without `.md`.
fn is_chapter_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Whether `seal` is empty or sixteen lower-case hex digits.
fn is_seal(seal: &str) -> bool {
    seal.is_empty() || (seal.len() == SEAL_DIGITS && seal.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')))
}

/// The rows written twice, then the rows out of order.
pub fn order(rows: &[Row]) -> Vec<String> {
    let mut problems = duplicates(rows);
    for pair in rows.windows(2) {
        if let [before, after] = pair
            && before.key() > after.key()
        {
            problems.push(format!("the row `{}` must come before `{}`; rows sort by chapter, kind and target", name(after), name(before)));
        }
    }
    problems
}

/// The rows written twice, wherever they stand.
pub fn duplicates(rows: &[Row]) -> Vec<String> {
    let mut sorted: Vec<&Row> = rows.iter().collect();
    sorted.sort_by(|a, b| a.key().cmp(&b.key()));
    let mut problems = Vec::new();
    for pair in sorted.windows(2) {
        if let [before, after] = pair
            && before.key() == after.key()
        {
            problems.push(format!("the row `{}` is written twice", name(after)));
        }
    }
    problems
}

/// A row as a person names it, by chapter, kind and target.
fn name(row: &Row) -> String {
    format!("{} {} {}", row.chapter, row.kind.name(), row.target)
}

/// The map's text, of `rows` sorted.
pub fn render(rows: &[Row]) -> String {
    let mut sorted: Vec<&Row> = rows.iter().collect();
    sorted.sort_by(|a, b| a.key().cmp(&b.key()));
    let mut text = format!("{HEADER}\n{COLUMNS}\n");
    for row in sorted {
        // Writing to a String cannot fail.
        let _ = writeln!(text, "{}\t{}\t{}\t{}\t{}", row.chapter, row.kind.name(), row.target, row.seal, row.note);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEAL: &str = "0123456789abcdef";

    fn map(rows: &str) -> String {
        format!("{HEADER}\n{COLUMNS}\n{rows}")
    }

    /// Verifies: [TOOL] R-DOC-10 a map of well-formed rows is read, and
    /// written back as it was.
    #[test]
    fn a_well_formed_map_is_read_and_written_back() {
        let text = map(&format!(
            "08-log\tchapter\t-\t{SEAL}\t\n08-log\tdecision\tD25\t\t\n08-log\titem\tsrc/log.rs#Log\t{SEAL}\tthe change adds a provided method\n"
        ));
        let rows = parse(&text).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].kind, Kind::Item);
        assert_eq!(rows[2].note, "the change adds a provided method");
        assert_eq!(order(&rows), Vec::<String>::new());
        assert_eq!(render(&rows), text);
        assert_eq!(parse(&map("")).unwrap(), Vec::new());
    }

    /// Verifies: [TOOL] R-DOC-10 rule 1, a malformed map is refused, a line
    /// each: a row of too few fields, an unknown kind, a chapter row with a
    /// target and a decision row without one, a bad seal, a bad chapter name,
    /// a carriage return, and a missing or wrong line of columns.
    #[test]
    fn a_malformed_map_is_refused() {
        let bad = [
            "08-log\tchapter\t-\t",
            "08-log\tpage\t-\t\t",
            "08-log\tchapter\tD25\t\t",
            "08-log\tdecision\t-\t\t",
            "08-log\tdecision\tD25\t0123456789ABCDEF\t",
            "08-log\tdecision\tD25\t0123\t",
            "doc/08-log\tdecision\tD25\t\t",
        ];
        for line in bad {
            let problems = parse(&map(&format!("{line}\n"))).unwrap_err();
            assert_eq!(problems.len(), 1, "{line}: {problems:?}");
            assert!(problems[0].starts_with("line 3 "), "{problems:?}");
        }
        assert_eq!(parse(&map("08-log\tchapter\t-\t\t\r\n")).unwrap_err().len(), 1);
        assert!(parse("# only a comment\n").unwrap_err()[0].contains("missing"));
        assert!(parse("CHAPTER\tKIND\n").unwrap_err()[0].starts_with("line 1 must name the columns"));
    }

    /// Verifies: [TOOL] R-DOC-10 rule 1, rows out of order and a row written
    /// twice are refused, and rendering sorts the rows.
    #[test]
    fn unsorted_and_duplicate_rows_are_refused() {
        let text = map("09-storage\ttree\tsrc/disk\t\t\n08-log\tdecision\tD25\t\t\n08-log\tdecision\tD25\t\t\n");
        let rows = parse(&text).unwrap();
        let problems = order(&rows);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("written twice"), "{problems:?}");
        assert!(problems[1].contains("must come before"), "{problems:?}");
        let apart = parse(&map("08-log\tdecision\tD25\t\t\n08-log\ttree\tsrc/disk\t\t\n08-log\tdecision\tD25\t\t\n")).unwrap();
        assert_eq!(duplicates(&apart).len(), 1, "a row twice is found even with another between");
        let sorted = parse(&render(&rows)).unwrap();
        assert_eq!(sorted[0].chapter, "08-log");
        assert_eq!(sorted[2].chapter, "09-storage");
    }
}
