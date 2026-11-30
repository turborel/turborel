//! A chapter's text as the Internals volume's check reads it (RULES.md
//! R-DOC-10): the decisions and rules it cites, which its map rows must
//! seal, and the house style of its running prose.
//!
//! Fenced blocks of code are skipped. So are inline code and link targets,
//! so a path or a URL is not taken for prose. The style holds for running
//! prose alone, outside tables and headings. It has no em or en dash, no
//! `**`, no colon before a space or a line's end, no number with a unit of
//! time, size or rate, which a chapter cites and never restates, and no word
//! of history, as the volume states the design as it stands.

use std::collections::BTreeSet;

use super::map::Kind;

/// What opens and closes a fenced block of code.
pub const FENCE: &str = "```";
/// The other fence Markdown accepts.
const TILDE_FENCE: &str = "~~~";
/// What starts a heading, and a row of a table.
const HEADING: char = '#';
const TABLE: char = '|';
/// What marks inline code.
const BACKTICK: char = '`';
/// What a link's target follows, and ends with.
const LINK_TARGET: &str = "](";
const LINK_TARGET_END: char = ')';
/// A reference link's definition, `[name]: target`, is a link target too.
const REFERENCE_DEFINITION: &str = "]: ";
/// The dashes the style leaves out.
const DASHES: [char; 2] = ['\u{2014}', '\u{2013}'];
/// Markdown's strong emphasis.
const STRONG: &str = "**";
/// Units of time, size and rate, which a number in the volume never carries.
const UNITS: &[&str] = &[
    "ns",
    "us",
    "µs",
    "μs",
    "ms",
    "s",
    "sec",
    "secs",
    "second",
    "seconds",
    "min",
    "mins",
    "minute",
    "minutes",
    "h",
    "hr",
    "hrs",
    "hour",
    "hours",
    "day",
    "days",
    "week",
    "weeks",
    "nanosecond",
    "nanoseconds",
    "microsecond",
    "microseconds",
    "millisecond",
    "milliseconds",
    "B",
    "KB",
    "kB",
    "KiB",
    "MB",
    "MiB",
    "GB",
    "GiB",
    "TB",
    "TiB",
    "PB",
    "PiB",
    "Kb",
    "Mb",
    "Gb",
    "byte",
    "bytes",
    "bit",
    "bits",
    "kilobyte",
    "kilobytes",
    "megabyte",
    "megabytes",
    "gigabyte",
    "gigabytes",
    "terabyte",
    "terabytes",
    "Hz",
    "kHz",
    "MHz",
    "GHz",
    "bps",
    "Kbps",
    "Mbps",
    "Gbps",
    "qps",
    "tps",
    "ops",
    "iops",
    "IOPS",
    "rps",
];
/// Words of history, lower case, which belong to the decisions.
const HISTORY_WORDS: &[&str] =
    &["now", "was", "wasn", "were", "weren", "formerly", "previously", "originally", "anymore", "nowadays", "recently"];
/// Pairs of words of history.
const HISTORY_PHRASES: &[(&str, &str)] = &[("used", "to"), ("no", "longer")];
/// Words before "used to" that make it the present passive, "is used to find".
const BE: &[&str] = &["is", "are", "be", "been", "being", "was", "were"];

/// Where a line stands in a chapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Prose,
    Table,
    Heading,
}

/// A line outside fenced code, numbered from 1, without its inline code and
/// link targets.
struct Line {
    number: usize,
    place: Place,
    text: String,
}

/// The lines of `chapter` outside fenced code.
fn lines(chapter: &str) -> Vec<Line> {
    let mut fenced = false;
    let mut found = Vec::new();
    for (number, line) in (1_usize..).zip(chapter.lines()) {
        let trimmed = line.trim_start();
        if trimmed.starts_with(FENCE) || trimmed.starts_with(TILDE_FENCE) {
            fenced = !fenced;
        } else if !fenced {
            let place = if trimmed.starts_with(HEADING) {
                Place::Heading
            } else if trimmed.starts_with(TABLE) {
                Place::Table
            } else {
                Place::Prose
            };
            found.push(Line { number, place, text: without_targets(&without_code(line)) });
        }
    }
    found
}

/// `line` without its inline code: a run of backticks to the next run of
/// the same length. A run that never closes is kept as written.
fn without_code(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let run_at = |at: usize| chars.get(at..).map_or(0, |rest| rest.iter().take_while(|&&c| c == BACKTICK).count());
    let starts_run = |at: usize| at == 0 || chars.get(at.saturating_sub(1)) != Some(&BACKTICK);
    let mut kept = String::new();
    let mut at = 0_usize;
    while at < chars.len() {
        let run = run_at(at).max(1);
        let after = at.saturating_add(run);
        let close = if run_at(at) > 0 { (after..chars.len()).find(|&k| run_at(k) == run && starts_run(k)) } else { None };
        if let Some(close) = close {
            kept.push(' ');
            at = close.saturating_add(run);
        } else {
            kept.extend(chars.get(at..after).unwrap_or_default());
            at = after;
        }
    }
    kept
}

/// `line` without its link targets.
fn without_targets(line: &str) -> String {
    if line.trim_start().starts_with('[') && line.contains(REFERENCE_DEFINITION) {
        return String::new();
    }
    let mut kept = String::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once(LINK_TARGET) {
        kept.push_str(before);
        kept.push(']');
        rest = after.split_once(LINK_TARGET_END).map_or("", |(_, tail)| tail);
    }
    kept.push_str(rest);
    kept
}

/// The decisions and rules `chapter` cites, outside code, each with its kind.
pub fn citations(chapter: &str) -> BTreeSet<(Kind, String)> {
    let mut cited = BTreeSet::new();
    for line in lines(chapter) {
        let chars: Vec<char> = line.text.chars().collect();
        for at in 0..chars.len() {
            let starts = at == 0 || chars.get(at.saturating_sub(1)).is_some_and(|&c| !c.is_alphanumeric() && c != '-');
            if starts {
                cited.extend(citation(&chars, at));
            }
        }
    }
    cited
}

/// The decision `D25` or rule `R-ERR-4` that starts at `at`, if one does.
fn citation(chars: &[char], at: usize) -> Option<(Kind, String)> {
    let rest = chars.get(at..)?;
    let count = |from: usize, accept: fn(&char) -> bool| rest.get(from..).map_or(0, |tail| tail.iter().take_while(|&c| accept(c)).count());
    let (kind, end) = match rest.first()? {
        'D' => {
            let digits = count(1, char::is_ascii_digit);
            (Kind::Decision, if digits > 0 { 1_usize.saturating_add(digits) } else { return None })
        }
        'R' => {
            let dash = count(2, char::is_ascii_uppercase).saturating_add(2);
            let digits = count(dash.saturating_add(1), char::is_ascii_digit);
            let formed = rest.get(1) == Some(&'-') && dash > 2 && rest.get(dash) == Some(&'-') && digits > 0;
            (Kind::Rule, if formed { dash.saturating_add(1).saturating_add(digits) } else { return None })
        }
        _ => return None,
    };
    let whole = rest.get(end).is_none_or(|c| !c.is_alphanumeric());
    whole.then(|| (kind, rest.get(..end).unwrap_or_default().iter().collect()))
}

/// What breaks the house style in `chapter`'s running prose, a line each.
pub fn style(chapter: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for line in lines(chapter).into_iter().filter(|line| line.place == Place::Prose) {
        problems.extend(breaks(&line.text).into_iter().map(|why| format!("line {} {why}", line.number)));
    }
    problems
}

/// How the prose `text` breaks the style.
fn breaks(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    if text.contains(DASHES) {
        found.push("has an em or en dash; write two sentences, or use a comma".to_owned());
    }
    if text.contains(STRONG) {
        found.push("has bold text; the volume sets no word in bold".to_owned());
    }
    if text.contains(": ") || text.trim_end().ends_with(':') {
        found.push("has a colon in running prose; end the sentence instead".to_owned());
    }
    if let Some(measure) = number_with_unit(text) {
        found.push(format!("states `{measure}`; cite the decision or setting that holds it"));
    }
    if let Some(word) = history(text) {
        found.push(format!("has `{word}`, a word of history; state the design as it stands"));
    }
    found
}

/// The first number in `text` with a unit of time, size or rate after it.
fn number_with_unit(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let starts =
        |at: usize| at == 0 || chars.get(at.saturating_sub(1)).is_some_and(|&c| !c.is_alphanumeric() && !matches!(c, '-' | '.' | '_'));
    let is_digit = |at: usize| chars.get(at).is_some_and(char::is_ascii_digit);
    let mut at = 0_usize;
    while at < chars.len() {
        if !(is_digit(at) && starts(at)) {
            at = at.saturating_add(1);
            continue;
        }
        let mut end = at;
        while is_digit(end) || (matches!(chars.get(end), Some('.' | ',')) && is_digit(end.saturating_add(1))) {
            end = end.saturating_add(1);
        }
        let unit_at = if matches!(chars.get(end), Some(' ' | '-')) { end.saturating_add(1) } else { end };
        let unit: String = chars.get(unit_at..).unwrap_or_default().iter().take_while(|c| c.is_alphabetic()).collect();
        if UNITS.contains(&unit.as_str()) {
            let number: String = chars.get(at..unit_at).unwrap_or_default().iter().collect();
            return Some(format!("{number}{unit}"));
        }
        at = end;
    }
    None
}

/// The first word or pair of words of history in `text`.
fn history(text: &str) -> Option<String> {
    let words: Vec<String> = text.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    for (at, word) in words.iter().enumerate() {
        if HISTORY_WORDS.contains(&word.as_str()) {
            return Some(word.clone());
        }
        let next = words.get(at.saturating_add(1)).map_or("", String::as_str);
        let before = at.checked_sub(1).and_then(|b| words.get(b)).map_or("", String::as_str);
        let phrase = HISTORY_PHRASES.iter().any(|&(first, second)| word == first && next == second);
        if phrase && !(word == "used" && BE.contains(&before)) {
            return Some(format!("{word} {next}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [TOOL] R-DOC-10 rule 5, the decisions and rules a chapter
    /// cites are found in prose, tables and headings, but not in fenced or
    /// inline code or link targets, and not inside a longer name or number.
    #[test]
    fn citations_are_found_outside_code() {
        let chapter = "# The log (D25)\n\nOne log (D470, R-ERR-4). See [the rule](../RULES.md#D99).\n\n\
                       | D30 | a row |\n\n```text\nD31 in a sketch\n```\n\nNot `D32`, R-DOC, RD33, D34a or R-DOC-10x.\n";
        let cited: Vec<(Kind, String)> = citations(chapter).into_iter().collect();
        let expected = [(Kind::Decision, "D25"), (Kind::Decision, "D30"), (Kind::Decision, "D470"), (Kind::Rule, "R-ERR-4")];
        assert_eq!(cited, expected.map(|(kind, name)| (kind, name.to_owned())));
    }

    /// Verifies: [TOOL] R-DOC-10 rule 6, each break of the style in running
    /// prose is refused by its line: an em dash, an en dash, bold text, a
    /// colon before a space and one ending a line, a number with a unit of
    /// time, of size, of rate and one joined to it by a hyphen, and words of
    /// history.
    #[test]
    fn breaks_of_the_style_are_refused() {
        let bad = [
            "A log \u{2014} one.",
            "Pages 1\u{2013}4.",
            "One **log**.",
            "It holds this: a log.",
            "It holds these:",
            "A page is 8 KiB.",
            "It waits 200 ms.",
            "It writes 100MB/s at most.",
            "A 64-bit hash.",
            "It waits 5 seconds.",
            "The log is now one.",
            "There was a second log.",
            "It used to keep two.",
            "It no longer keeps two.",
        ];
        for line in bad {
            let problems = style(&format!("# Title\n\n{line}\n"));
            assert_eq!(problems.len(), 1, "{line}: {problems:?}");
            assert!(problems[0].starts_with("line 3 "), "{problems:?}");
        }
    }

    /// Verifies: [TOOL] R-DOC-10 rule 6 holds for running prose alone: code
    /// blocks, inline code, tables, headings and link targets may hold what
    /// prose may not, and numbers without units, citations, section numbers
    /// and the passive "is used to" pass.
    #[test]
    fn code_tables_headings_and_targets_are_not_prose() {
        let chapter = "# Title: the log \u{2014} one\n\n| Kind | Text: **bold** 8 KiB |\n|---|---|\n\n```text\nnow: 4 ms \u{2014} **x**\n```\n\n\
                       See `a: b` and [the log](https://example.org/a:b \"t: x\").\n[ref]: https://example.org/x\n\
                       A log is used to recover (D25, §8.6). It keeps 3 copies, and R-DOC-10 holds. Knowledge was not lost.\n";
        assert_eq!(style(chapter), vec!["line 12 has `was`, a word of history; state the design as it stands".to_owned()]);
        assert_eq!(style("It keeps 3 copies of 2 logs, in Volume 2.\n"), Vec::<String>::new());
    }
}
