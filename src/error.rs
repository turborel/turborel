//! Errors as SQLCODE values. Every negative value is implementor-defined
//! [X3.135-1986 §3.3, §7.3 GR3b ii]; 100 means "no data" and is not an error
//! [X3.135-1986 §7.3 GR3a]; 0 is success. Each also has an SQLSTATE
//! (`state.rs`).

mod bound;
mod fenced;
mod more;
mod spatial;
mod state;
mod subject;
mod targets;
mod triggered;
mod users;
mod warnings;

use std::fmt;

pub use more::More;
pub use spatial::SPATIAL_STATES;
pub use state::SqlState;
pub use subject::{RoutineSubject, Signalled, Subject};
pub use triggered::Triggered;
pub use warnings::Warnings;

/// The kinds of error, each with its negative SQLCODE as its discriminant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    /// Input is not made of valid `<token>`s and `<separator>`s ([X3.135-1986 §5.1-§5.3]).
    Lexical = -101,
    /// Input violates a Format (the BNF).
    Syntax = -102,
    /// Input matches the BNF but violates a numbered Syntax Rule.
    SyntaxRule = -103,
    /// The applicable `<privileges>` do not include the needed action [X3.135-1986 §6.6].
    /// Or a statement's authorization is refused, its session kept, as SET
    /// SESSION AUTHORIZATION's is (SQLSTATE 28000) [ISO/IEC 9075:1992 §16.4
    /// GR5], and a cluster's range a certificate does not bind (28T02,
    /// RULES.md D3720).
    Privilege = -104,
    /// An integrity constraint would be violated [X3.135-1986 §4.5]. It may
    /// be NOT NULL, UNIQUE or PRIMARY KEY, CHECK, FOREIGN KEY, a domain's or
    /// an assertion [ISO/IEC 9075:1992 §4.10]. Or a row would leave a view
    /// WITH CHECK OPTION [X3.135-1986 §6.5 GR3a].
    Constraint = -201,
    /// A General Rule "shall" failed at run time (overflow, division by zero).
    Data = -301,
    /// The cursor is not in the state or position the statement requires
    /// [X3.135-1986 §8.1 GR1, §8.4 GR1, §8.6 GR1, §8.8 GR1, §8.11 GR1].
    Cursor = -501,
    /// \[EXTENSION\] [ISO/IEC 9075-4:2006 draft §17.2, §17.3] An exception
    /// condition a `<signal statement>` or `<resignal statement>` raised and
    /// no handler handled. Its SQLSTATE is the one signalled, or 45000 for a
    /// condition declared with none. Its SQLCODE is implementor-defined
    /// [X3.135-1986 §7.3 GR3b ii].
    Signalled = -401,
    /// A single-row SELECT found more than one row [X3.135-1986 §8.10 GR2],
    /// or a subquery that may give at most one row gave more [X3.135-1986 §5.11 GR1]
    /// [ISO/IEC 9075:1992 §7.11 GR1].
    Cardinality = -811,
    /// \[DESIGN\] The transaction conflicted with another. It could not have
    /// or wait for a lock, or its engine refused a write or commit (RULES.md
    /// D28, D29). The statement is undone, or for a refused commit the
    /// transaction.
    Conflict = -911,
    /// \[DESIGN\] The transaction policy forbids using an engine this way.
    Policy = -912,
    /// [ISO/IEC 9075:1992 §14.1 GR1, §13.6-§13.10 GR1, §12.3 GR6c v] The
    /// statement is not allowed in the transaction's state. It is SET
    /// TRANSACTION, SET SESSION AUTHORIZATION [§16.4 GR1] or DISCONNECT
    /// [§15.3 GR6] while one is active, or a change of data or schemas in a
    /// READ ONLY one. \[EXTENSION\] Or it is a statement that runs outside a
    /// transaction while one is active.
    TransactionState = -917,
    /// \[DESIGN\] The memory budget cannot grant what the statement needs
    /// (RULES.md D38, `memory.rs`), or a buffer pool has every frame held.
    Resources = -918,
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §22.1, Table 23] A connection
    /// exception. A server refused a connection or its credentials, or the
    /// connection failed, its messages malformed or the server going away.
    Connection = -919,
    /// \[DESIGN\] The statement was canceled, from another thread or by a
    /// server's client (RULES.md D44); it is undone, its transaction goes
    /// on.
    Cancelled = -920,
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §17, §22.1] A dynamic SQL error
    /// (SQLSTATE class 07). A prepared statement was not given one value for
    /// each of its parameters, or was executed or opened as it cannot be.
    Dynamic = -921,
    /// \[DESIGN\] A commit in doubt (RULES.md D25). Its commit record was
    /// written but could not be synced, so whether it committed is known
    /// only once the database is opened again and recovered from what its
    /// log holds. Meanwhile no other session sees its changes, and the
    /// database takes no change. SQLSTATE 08007, transaction resolution
    /// unknown [ISO/IEC 9075:1992 §4.29, §22.1].
    InDoubt = -922,
    /// \[DESIGN\] A participant could not promise to commit, so COMMIT rolled back instead.
    CommitFailed = -913,
    /// \[DESIGN\] A change could not be undone, so its table is damaged. The
    /// table no longer shows a state the transactions produced, and every
    /// later statement on it is refused (RULES.md D19).
    Damaged = -914,
    /// \[DESIGN\] The operating system or a file-system plug-in reported an
    /// error reading, writing or syncing a file (RULES.md D30).
    Io = -915,
    /// \[DESIGN\] Stored data failed its checksum or is not in the format
    /// expected. It was corrupted, or never completely written (RULES.md D30).
    Corrupt = -916,
    /// Valid SQL that this implementation does not process, because it is
    /// not built or is beyond one of its limits (RULES.md D18).
    Unsupported = -900,
    /// Misuse of the host (Rust) API, which lies outside the standard.
    Api = -910,
}

/// An error. It holds its kind, which sets the SQLCODE, what happened, and
/// the rule of a standard it breaks, if it breaks one (RULES.md R-ERR-2).
///
/// Code writes a message as its source cites it, `"[X3.135-1986 §5.7 SR3b]
/// column ID is ambiguous"`, and the error keeps the citation apart from
/// the text. Here `rule()` is `X3.135-1986 §5.7 SR3b` and `msg` is `column
/// ID is ambiguous`. The tags `[DESIGN]` and `[EXTENSION]`, which mark in the
/// source what no standard governs, are not kept, because they tell a
/// reader of the error nothing.
#[derive(Debug, Clone)]
pub struct SqlError {
    /// The kind of error.
    pub code: Code,
    /// What happened, in plain words.
    pub msg: String,
    /// Character offset into the statement, when known. It is where the
    /// token or construct the error is about begins. For an OPEN, a position
    /// is in the cursor's specification, as declared.
    pub pos: Option<usize>,
    /// \[EXTENSION\] Its SQLSTATE, where closer than its code's
    /// (`SqlState::of`), such as a subclass or another class.
    pub state: Option<SqlState>,
    /// \[DESIGN\] What more it tells, where it tells more. That is the
    /// rule it breaks (`rule`), what it is about (`subject`) and the
    /// triggered actions it failed (`chain`), kept behind one box so an
    /// error stays small (RULES.md D1585).
    pub more: Option<Box<More>>,
}

impl SqlError {
    /// An error with no position in the statement.
    ///
    /// An error is the rare path, so it is built out of line and each
    /// branch that builds one is cold (RULES.md D2880).
    #[cold]
    pub fn new(code: Code, msg: impl Into<String>) -> Self {
        let (rule, msg) = cited(&msg.into());
        let mut e = SqlError { code, msg, pos: None, state: None, more: None };
        e.set_rule(rule);
        e
    }
    /// An error at character `pos` of the statement, built out of line as
    /// `new`'s is.
    #[cold]
    pub fn at(code: Code, pos: usize, msg: impl Into<String>) -> Self {
        SqlError { pos: Some(pos), ..SqlError::new(code, msg) }
    }

    /// Its message, with the rule it breaks after it if it breaks one. It is
    /// for an error that reports this one inside its own message.
    pub fn described(&self) -> String {
        match self.rule() {
            Some(rule) => format!("{} [{rule}]", self.msg),
            None => self.msg.clone(),
        }
    }
    /// This error, at character `pos` of the statement unless it has a
    /// position already. An error takes the position of the innermost
    /// construct that has one, as the binder places each construct's errors
    /// as it binds it.
    #[must_use]
    pub fn or_at(mut self, pos: usize) -> Self {
        self.pos.get_or_insert(pos);
        self
    }

    /// This error, of a text read again that begins `by` characters into
    /// the statement. Its position, if it has one, is moved into the
    /// statement.
    #[must_use]
    pub fn shifted(mut self, by: usize) -> Self {
        self.pos = self.pos.map(|p| p.saturating_add(by));
        self
    }

    /// This error, with the SQLSTATE `state` [ISO/IEC 9075:1992 §22.1].
    #[must_use]
    pub fn with_state(mut self, state: SqlState) -> Self {
        self.state = Some(state);
        self
    }

    /// This error, about `subject` [ISO/IEC 9075:1992 §18.1 GR3].
    #[must_use]
    pub fn about(mut self, subject: Subject) -> Self {
        // What a client is told beside the names is kept (RULES.md D186).
        let kept = self.take_subject().unwrap_or_default();
        let (detail, hint, data_type) = (subject.detail.or(kept.detail), subject.hint.or(kept.hint), subject.data_type.or(kept.data_type));
        *self.subject_or_default() = Subject { detail, hint, data_type, ..subject };
        self
    }

    /// Whether this error names nothing it is about, though a client may be
    /// told more of it (`Subject::names_nothing`).
    pub fn about_nothing(&self) -> bool {
        self.subject().is_none_or(Subject::names_nothing)
    }

    /// This error, about `subject` unless it is about something already. An
    /// error names what the innermost construct that knows it says it is
    /// about [ISO/IEC 9075:1992 §18.1 GR3].
    #[must_use]
    pub fn or_about(self, subject: Subject) -> Self {
        if self.about_nothing() { self.about(subject) } else { self }
    }

    /// This error, if a syntax error or access rule violation about
    /// nothing yet, about the table or view `table` [ISO/IEC 9075:1992
    /// §18.1 GR3g]; another condition as it is.
    #[must_use]
    pub fn or_about_table(self, table: (String, String)) -> Self {
        if self.sqlstate().is_syntax_or_access() { self.or_about(Subject::table(table)) } else { self }
    }

    /// \[EXTENSION\] The SQLSTATE. It is the one it was raised with, or its
    /// code's [ISO/IEC 9075:1992 §22.1].
    pub fn sqlstate(&self) -> SqlState {
        self.state.unwrap_or_else(|| SqlState::of(self.code))
    }

    /// The SQLCODE, a negative number whose value is implementor-defined
    /// [X3.135-1986 §7.3 GR3b ii].
    #[expect(clippy::as_conversions, reason = "R-NUM-2 deviation: a field-less enum's discriminant is its SQLCODE, and the cast is exact")]
    pub fn sqlcode(&self) -> i32 {
        self.code as i32
    }
}

impl fmt::Display for SqlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SQLCODE {} (SQLSTATE {}): {}", self.sqlcode(), self.sqlstate(), self.described())?;
        if let Some(p) = self.pos {
            write!(f, " (at character {p})")?;
        }
        Ok(())
    }
}

/// The tags that mark, in the source, what no standard governs.
const TAGS: [&str; 2] = ["[DESIGN]", "[EXTENSION]"];
/// The standards a citation may name, as the source's messages name them.
/// They are SQL's parts, SQL/MM's, Simple feature access, and the XML,
/// XQuery and property graph texts the code follows. A citation names one
/// whole, then a space or its end.
const STANDARDS: [&str; 19] = [
    "X3.135-1986",
    "ISO/IEC 9075:1992",
    "ISO/IEC 9075-2:2023",
    "ISO/IEC 9075-4:2006 draft",
    "ISO/IEC 9075-14:2006 draft",
    "ISO/IEC 13249-2:2002",
    "ISO/IEC 13249-3:2016",
    "OGC 06-103r4",
    "OGC 06-104r4",
    "XML",
    "Namespaces",
    "Schema1",
    "Schema2",
    "XQuery",
    "XQueryFO",
    "XQueryDM",
    "Serialization",
    "GS",
    "P1",
];

/// Whether `rule` cites one of `STANDARDS`.
fn names_a_standard(rule: &str) -> bool {
    STANDARDS.iter().any(|s| rule.strip_prefix(s).is_some_and(|after| after.is_empty() || after.starts_with(' ')))
}

/// What `text`, after an opening bracket, holds before the bracket that
/// closes it, and what follows that. A citation may hold brackets of its
/// own, as `[XML §4.1 [66]]` does.
fn bracketed(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0_usize;
    for (at, c) in text.char_indices() {
        if c == '[' {
            depth = depth.saturating_add(1);
        } else if c == ']' {
            if depth == 0 {
                return Some((text.get(..at)?, text.get(at.saturating_add(1)..)?));
            }
            depth = depth.saturating_sub(1);
        }
    }
    None
}

/// The rule a message as the source writes it cites first, and its text.
/// Its leading tags are dropped, a leading citation of a standard is taken
/// out, and the decisions of RULES.md it cites are taken out too. A message
/// that cites nothing is its own text.
fn cited(message: &str) -> (Option<String>, String) {
    let mut text = message.trim_start();
    while let Some(rest) = TAGS.iter().find_map(|t| text.strip_prefix(t)) {
        text = rest.trim_start();
    }
    let citation = text.strip_prefix('[').and_then(bracketed).filter(|(rule, _)| names_a_standard(rule));
    match citation {
        Some((rule, rest)) => (Some(rule.to_owned()), without_decisions(rest.trim_start())),
        None => (None, without_decisions(text)),
    }
}

/// How a message's source cites a decision of RULES.md.
const DECISION: &str = "RULES.md D";
/// What joins the decisions of one citation, as in `RULES.md D18, D106`.
const DECISION_JOINS: [&str; 3] = [", D", " and D", " to D"];

/// `text` without the decisions of RULES.md its source cites, as
/// `RULES.md D57: ` before it or ` (RULES.md D18, D106)` within it. The
/// source cites them for its reader. The manual cites no decision, so a
/// message shows none either, and any other mention is kept.
fn without_decisions(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(DECISION) {
        let past = past_decisions(after);
        if let Some(next) = past.and_then(|p| p.strip_prefix(')')).filter(|_| before.ends_with('(')) {
            shown.push_str(before.trim_end_matches('(').trim_end());
            rest = if shown.is_empty() { next.trim_start() } else { next };
        } else if let Some(next) = past.and_then(|p| p.strip_prefix(": ")).filter(|_| shown.is_empty() && before.is_empty()) {
            rest = next;
        } else {
            shown.push_str(before);
            shown.push_str(DECISION);
            rest = after;
        }
    }
    shown.push_str(rest);
    shown
}

/// What follows the numbers of a citation of decisions, `text` being what
/// follows its first `RULES.md D`; none if no number follows.
fn past_decisions(text: &str) -> Option<&str> {
    let mut rest = past_digits(text)?;
    while let Some(next) = DECISION_JOINS.iter().find_map(|join| rest.strip_prefix(join)).and_then(past_digits) {
        rest = next;
    }
    Some(rest)
}

/// `text` past the digits it begins with, if it begins with any.
fn past_digits(text: &str) -> Option<&str> {
    let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
    (rest.len() < text.len()).then_some(rest)
}

/// The result of anything that can fail with an `SqlError`.
pub type Result<T> = std::result::Result<T, SqlError>;

/// `SqlError::or_at` for a result's error.
pub trait At {
    /// The result, its error at character `pos` unless it has a position.
    #[must_use]
    fn or_at(self, pos: usize) -> Self;
}

impl<T> At for Result<T> {
    fn or_at(self, pos: usize) -> Self {
        self.map_err(|e| e.or_at(pos))
    }
}

/// A new `SqlError`, as an `Err`.
///
/// # Errors
///
/// Always, as the error is the result.
pub fn fail<T>(code: Code, msg: impl Into<String>) -> Result<T> {
    Err(SqlError::new(code, msg))
}

/// A new `SqlError` with the SQLSTATE `state`, as an `Err`.
///
/// # Errors
///
/// Always, as the error is the result.
pub fn fail_with<T>(code: Code, state: SqlState, msg: impl Into<String>) -> Result<T> {
    Err(SqlError::new(code, msg).with_state(state))
}

// Unit tests of the SQLCODE of each code, as listed in CONFORMANCE.md
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// The documented number of each code. The match is exhaustive, so a new
    /// code cannot be added without giving it a number here.
    fn documented(code: Code) -> i32 {
        match code {
            Code::Lexical => -101,
            Code::Syntax => -102,
            Code::SyntaxRule => -103,
            Code::Privilege => -104,
            Code::Constraint => -201,
            Code::Data => -301,
            Code::Cursor => -501,
            Code::Signalled => -401,
            Code::Cardinality => -811,
            Code::Conflict => -911,
            Code::Policy => -912,
            Code::TransactionState => -917,
            Code::Resources => -918,
            Code::Connection => -919,
            Code::Cancelled => -920,
            Code::Dynamic => -921,
            Code::InDoubt => -922,
            Code::CommitFailed => -913,
            Code::Damaged => -914,
            Code::Io => -915,
            Code::Corrupt => -916,
            Code::Unsupported => -900,
            Code::Api => -910,
        }
    }

    /// Verifies: [DESIGN] RULES.md R-ERR-2. An error keeps the rule of a
    /// standard its source cites apart from its message, which says what
    /// happened in plain words; the source's tags for what no standard
    /// governs are dropped; a message citing nothing is its own text; the
    /// error shows its message, then its rule, then its position.
    #[test]
    fn errors_keep_their_rule_apart_from_their_message() {
        let e = SqlError::at(Code::SyntaxRule, 12, "[X3.135-1986 §5.7 SR3b] column ID is ambiguous; qualify it");
        assert_eq!((e.rule(), e.msg.as_str()), (Some("X3.135-1986 §5.7 SR3b"), "column ID is ambiguous; qualify it"));
        assert_eq!(
            e.to_string(),
            "SQLCODE -103 (SQLSTATE 42000): column ID is ambiguous; qualify it [X3.135-1986 §5.7 SR3b] (at character 12)"
        );
        let tagged = SqlError::new(Code::Api, "[EXTENSION] [ISO/IEC 9075:1992 §21.1] only SELECT is granted");
        assert_eq!((tagged.rule(), tagged.msg.as_str()), (Some("ISO/IEC 9075:1992 §21.1"), "only SELECT is granted"));
        let design = SqlError::new(Code::Api, "[DESIGN] no index T_X");
        assert_eq!((design.rule(), design.msg.as_str()), (None, "no index T_X"));
        let plain = SqlError::new(Code::Io, "[see below] the disk is full");
        assert_eq!((plain.rule(), plain.msg.as_str()), (None, "[see below] the disk is full"));
        assert_eq!(e.described(), "column ID is ambiguous; qualify it [X3.135-1986 §5.7 SR3b]");
    }

    /// Verifies: [DESIGN] RULES.md R-ERR-2: a message shows no decision of
    /// RULES.md its source cites, before its text, after it or within it,
    /// one decision or several, and keeps any other mention as written.
    #[test]
    fn messages_show_no_decision_their_source_cites() {
        let cases = [
            ("[DESIGN] RULES.md D57: a deposed database is opened again", "a deposed database is opened again"),
            ("[DESIGN] RULES.md D57, D1413: connect again", "connect again"),
            ("[DESIGN] no key is of T (RULES.md D81, D120)", "no key is of T"),
            ("[EXTENSION] it serves kinds alone (RULES.md D229); ask for one", "it serves kinds alone; ask for one"),
            ("[ISO/IEC 9075-2:2023 §11.10] (RULES.md D81) column C is kept", "column C is kept"),
            ("[DESIGN] see RULES.md D12 and (RULES.md Dx)", "see RULES.md D12 and (RULES.md Dx)"),
        ];
        for (source, shown) in cases {
            assert_eq!(SqlError::new(Code::Api, source).msg, shown, "{source}");
        }
        let cited = SqlError::new(Code::Api, "[ISO/IEC 9075-2:2023 §11.10] (RULES.md D81) column C is kept");
        assert_eq!(cited.rule(), Some("ISO/IEC 9075-2:2023 §11.10"));
    }

    /// Verifies: [DESIGN] RULES.md R-ERR-2. Every standard the source's
    /// messages cite is kept apart as the rule, SQL/MM's, Simple feature
    /// access, and the XML, XQuery and property graph texts among them. A
    /// citation holding brackets of its own is taken whole. A word that only
    /// begins like a standard's name cites none. These citations were once
    /// left in the message.
    #[test]
    fn every_standard_cited_is_kept_apart() {
        for (message, rule) in [
            ("[ISO/IEC 13249-2:2002 §6.4.2] every word is a stop word", "ISO/IEC 13249-2:2002 §6.4.2"),
            ("[ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §20.3] no organization", "ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §20.3"),
            ("[OGC 06-104r4 §7.2] no such geometry", "OGC 06-104r4 §7.2"),
            ("[EXTENSION] [XML 1.1 §2.2] not a character", "XML 1.1 §2.2"),
            ("[XML §4.1 [66]] not a character reference", "XML §4.1 [66]"),
            ("[Namespaces 1.0 §3 [6]] not a name", "Namespaces 1.0 §3 [6]"),
            ("[Schema1 §3.1.2] not a schema", "Schema1 §3.1.2"),
            ("[Schema2 §4.1.5] not a list", "Schema2 §4.1.5"),
            ("[XQuery §2.5.4.3] no annotation", "XQuery §2.5.4.3"),
            ("[XQueryFO §7.6.1.1] no match", "XQueryFO §7.6.1.1"),
            ("[XQueryDM §6.1] no node", "XQueryDM §6.1"),
            ("[Serialization §5] not serialized", "Serialization §5"),
            ("[GS §10.1] several graphs", "GS §10.1"),
            ("[P1 §4.4] a bound below 1", "P1 §4.4"),
        ] {
            let e = SqlError::new(Code::Data, message);
            assert_eq!(e.rule(), Some(rule), "{message}");
            assert!(!e.msg.starts_with('['), "{message}: {}", e.msg);
        }
        let near = SqlError::new(Code::Data, "[XMLTABLE] not a citation");
        assert_eq!((near.rule(), near.msg.as_str()), (None, "[XMLTABLE] not a citation"));
    }

    /// Verifies: [DESIGN] RULES.md R-ERR-2. The rule of each standard a
    /// message cites first is kept apart, not the SQL standards' alone.
    /// Those are SQL/MM Spatial of either text, SQL/MM Full-Text, Simple
    /// feature access, XQuery and its functions, and XML.
    ///
    /// Regression test (R-TEST-7). A message citing a standard not of SQL
    /// kept its citation in its text, and had no rule.
    #[test]
    fn errors_keep_the_rule_of_every_standard_cited() {
        for rule in [
            "ISO/IEC 13249-3:2016 §5.1.6 Description 3c",
            "ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §20.3",
            "ISO/IEC 13249-2:2002 §5.1.9",
            "OGC 06-104r4 §7.2.8",
            "XQuery §4.11",
            "XQueryFO §7.6.1.1",
            "XML 1.1 §2.2",
        ] {
            let e = SqlError::new(Code::Data, format!("[EXTENSION] [{rule}] what happened"));
            assert_eq!((e.rule(), e.msg.as_str()), (Some(rule), "what happened"));
        }
    }

    /// Verifies: [X3.135-1986 §3.3, §7.3 GR3b ii] every error sets a negative
    /// SQLCODE; [DESIGN] its implementor-defined value is the documented one.
    #[test]
    fn each_code_has_its_documented_sqlcode() {
        let all = [
            Code::Lexical,
            Code::Syntax,
            Code::SyntaxRule,
            Code::Privilege,
            Code::Constraint,
            Code::Data,
            Code::Cursor,
            Code::Signalled,
            Code::Cardinality,
            Code::Conflict,
            Code::Policy,
            Code::TransactionState,
            Code::Resources,
            Code::Connection,
            Code::Cancelled,
            Code::Dynamic,
            Code::InDoubt,
            Code::CommitFailed,
            Code::Damaged,
            Code::Io,
            Code::Corrupt,
            Code::Unsupported,
            Code::Api,
        ];
        for code in all {
            let sqlcode = SqlError::new(code, "").sqlcode();
            assert_eq!(sqlcode, documented(code), "{code:?}");
            assert!(sqlcode < 0_i32, "{code:?}");
            let state = SqlError::new(code, "").sqlstate();
            assert_eq!(state, SqlState::of(code));
            assert!(state.as_str().len() == 5 && state.as_str().bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase()), "{state}");
            // [ISO/IEC 9075:1992 §22.1] a class this implementation defines
            // begins with 5 to 9 or I to Z; its subclass is the SQLCODE's digits.
            if state.class() == "TB" {
                assert_eq!(state.as_str().get(2..), Some(sqlcode.unsigned_abs().to_string().as_str()), "{code:?}");
            }
        }
    }

    /// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §22.1] an error raised with
    /// a closer SQLSTATE keeps it; one raised without has its code's; the
    /// message shows both values.
    #[test]
    fn an_error_has_its_sqlstate() {
        let plain = SqlError::new(Code::Data, "x");
        assert_eq!(plain.sqlstate(), SqlState::DATA_EXCEPTION);
        let closer = plain.with_state(SqlState::DIVISION_BY_ZERO);
        assert_eq!((closer.sqlstate().as_str(), closer.sqlstate().class()), ("22012", "22"));
        assert_eq!(closer.to_string(), "SQLCODE -301 (SQLSTATE 22012): x");
    }
}
