//! Errors as SQLCODE values. Every negative value is implementor-defined
//! [X3.135-1986 §3.3, §7.3 GR3b ii]; 100 means "no data" and is not an error
//! [X3.135-1986 §7.3 GR3a]; 0 is success. Each also has an SQLSTATE
//! (`state.rs`).

mod spatial;
mod state;
mod subject;
mod warnings;

use std::fmt;

pub use spatial::SPATIAL_STATES;
pub use state::SqlState;
pub use subject::{RoutineSubject, Signalled, Subject};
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
    Privilege = -104,
    /// An integrity constraint would be violated [X3.135-1986 §4.5]: NOT NULL,
    /// UNIQUE or PRIMARY KEY, CHECK, FOREIGN KEY, a domain's or an assertion
    /// [ISO/IEC 9075:1992 §4.10]; or a row would leave a view WITH CHECK
    /// OPTION [X3.135-1986 §6.5 GR3a].
    Constraint = -201,
    /// A General Rule "shall" failed at run time (overflow, division by zero).
    Data = -301,
    /// The cursor is not in the state or position the statement requires
    /// [X3.135-1986 §8.1 GR1, §8.4 GR1, §8.6 GR1, §8.8 GR1, §8.11 GR1].
    Cursor = -501,
    /// \[EXTENSION\] [ISO/IEC 9075-4:2006 draft §17.2, §17.3] An exception
    /// condition a `<signal statement>` or `<resignal statement>` raised and
    /// no handler handled, its SQLSTATE the one signalled, 45000 of a
    /// condition declared with none. Its SQLCODE is implementation-defined
    /// [ISO/IEC 9075-2:2023 §24.2].
    Signalled = -401,
    /// A single-row SELECT found more than one row [X3.135-1986 §8.10 GR2],
    /// or a subquery that may give at most one row gave more [X3.135-1986 §5.11 GR1]
    /// [ISO/IEC 9075:1992 §7.11 GR1].
    Cardinality = -811,
    /// \[DESIGN\] The transaction conflicted with another: a lock it could not
    /// have or wait for, or a write or commit its engine refused (RULES.md
    /// D28, D29). The statement, or for a refused commit the transaction, is undone.
    Conflict = -911,
    /// \[DESIGN\] The transaction policy forbids using an engine this way.
    Policy = -912,
    /// [ISO/IEC 9075:1992 §14.1 GR1, §13.6-§13.10 GR1, §12.3 GR6c v] The
    /// statement is not allowed in the transaction's state: SET
    /// TRANSACTION, SET SESSION AUTHORIZATION [§16.4 GR1] or DISCONNECT
    /// [§15.3 GR6] while one is active, a change of data or schemas in a
    /// READ ONLY one; \[EXTENSION\] or a statement that runs outside a
    /// transaction while one is active.
    TransactionState = -917,
    /// \[DESIGN\] The memory budget cannot grant what the statement needs
    /// (RULES.md D38, `memory.rs`), or a buffer pool has every frame held.
    Resources = -918,
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §22.1, Table 23] A connection
    /// exception: a server refused a connection or its credentials, or the
    /// connection failed, its messages malformed or the server going away.
    Connection = -919,
    /// \[DESIGN\] The statement was cancelled, from another thread or by a
    /// server's client (RULES.md D44); it is undone, its transaction goes
    /// on.
    Cancelled = -920,
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §17, §22.1] A dynamic SQL error: a
    /// prepared statement given values not one for each of its parameters,
    /// or executed or opened as it cannot be (SQLSTATE class 07).
    Dynamic = -921,
    /// \[DESIGN\] A commit in doubt (RULES.md D25): its commit record was
    /// written but could not be synced, so whether it committed is known
    /// only once the database is opened again and recovered from what its
    /// log holds. Meanwhile no other session sees its changes, and the
    /// database takes no change. SQLSTATE 08007, transaction resolution
    /// unknown [ISO/IEC 9075:1992 §4.29, §22.1].
    InDoubt = -922,
    /// \[DESIGN\] A participant could not promise to commit, so COMMIT rolled back instead.
    CommitFailed = -913,
    /// \[DESIGN\] A change could not be undone, so its table is damaged: the
    /// table no longer shows a state the transactions produced, and every
    /// later statement on it is refused (RULES.md D19).
    Damaged = -914,
    /// \[DESIGN\] The operating system or a file-system plug-in reported an
    /// error reading, writing or syncing a file (RULES.md D30).
    Io = -915,
    /// \[DESIGN\] Stored data failed its checksum or is not in the format
    /// expected: it was corrupted, or never completely written (RULES.md D30).
    Corrupt = -916,
    /// Valid SQL that this implementation does not process: not built yet,
    /// or beyond one of its limits (RULES.md D18).
    Unsupported = -900,
    /// Misuse of the host (Rust) API, which lies outside the standard.
    Api = -910,
}

/// An error: its kind, which sets the SQLCODE, what happened, and the rule
/// of a standard it breaks, if it breaks one (RULES.md R-ERR-2).
///
/// Code writes a message as its source cites it, `"[X3.135-1986 §5.7 SR3b]
/// column ID is ambiguous"`, and the error keeps the citation apart from
/// the text: `rule` is `X3.135-1986 §5.7 SR3b`, `msg` is `column ID is
/// ambiguous`. The tags `[DESIGN]` and `[EXTENSION]`, which mark in the
/// source what no standard governs, are not kept: they tell a reader of the
/// error nothing.
#[derive(Debug, Clone)]
pub struct SqlError {
    /// The kind of error.
    pub code: Code,
    /// What happened, in plain words.
    pub msg: String,
    /// The rule of a standard broken, as the standard prints it, if one is:
    /// `X3.135-1986 §8.3 SR6`, `ISO/IEC 9075:1992 §11.8 GR7`.
    pub rule: Option<String>,
    /// Character offset into the statement, when known: where the token, or
    /// the construct, it is about begins. For an OPEN, a position is in the
    /// cursor's specification, as declared.
    pub pos: Option<usize>,
    /// \[EXTENSION\] Its SQLSTATE, where closer than its code's
    /// (`SqlState::of`): a subclass, or another class.
    pub state: Option<SqlState>,
    /// \[EXTENSION\] What it is about, where known: the constraint, table,
    /// column or cursor GET DIAGNOSTICS gives [ISO/IEC 9075:1992 §18.1].
    pub subject: Option<Box<Subject>>,
}

impl SqlError {
    /// An error with no position in the statement.
    pub fn new(code: Code, msg: impl Into<String>) -> Self {
        let (rule, msg) = cited(&msg.into());
        SqlError { code, msg, rule, pos: None, state: None, subject: None }
    }
    /// An error at character `pos` of the statement.
    pub fn at(code: Code, pos: usize, msg: impl Into<String>) -> Self {
        SqlError { pos: Some(pos), ..SqlError::new(code, msg) }
    }

    /// Its message, with the rule it breaks after it if it breaks one: for
    /// an error that reports this one inside its own message.
    pub fn described(&self) -> String {
        match &self.rule {
            Some(rule) => format!("{} [{rule}]", self.msg),
            None => self.msg.clone(),
        }
    }
    /// This error, at character `pos` of the statement unless it has a
    /// position already: an error takes the position of the innermost
    /// construct that has one, the binder placing each construct's errors
    /// as it binds it.
    #[must_use]
    pub fn or_at(mut self, pos: usize) -> Self {
        self.pos.get_or_insert(pos);
        self
    }

    /// This error, of a text read again that begins `by` characters into
    /// the statement: its position, if it has one, in the statement.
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
        let kept = self.subject.take().map(|s| *s).unwrap_or_default();
        let (detail, hint, data_type) = (subject.detail.or(kept.detail), subject.hint.or(kept.hint), subject.data_type.or(kept.data_type));
        self.subject = Some(Box::new(Subject { detail, hint, data_type, ..subject }));
        self
    }

    /// Whether this error names nothing it is about, though a client may be
    /// told more of it (`Subject::names_nothing`).
    pub fn about_nothing(&self) -> bool {
        self.subject.as_deref().is_none_or(Subject::names_nothing)
    }

    /// This error, about `subject` unless it is about something already:
    /// an error names what the innermost construct that knows it says it
    /// is about [ISO/IEC 9075:1992 §18.1 GR3].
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

    /// \[EXTENSION\] The SQLSTATE: the one it was raised with, or its
    /// code's [ISO/IEC 9075:1992 §22.1].
    pub fn sqlstate(&self) -> SqlState {
        self.state.unwrap_or_else(|| SqlState::of(self.code))
    }

    /// The SQLCODE: a negative number whose value is implementor-defined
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
/// The standards a citation may name.
const STANDARDS: [&str; 5] =
    ["X3.135-1986", "ISO/IEC 9075:1992", "ISO/IEC 9075-2:2023", "ISO/IEC 9075-4:2006 draft", "ISO/IEC 9075-14:2006 draft"];

/// The rule a message as the source writes it cites first, and its text:
/// its leading tags dropped, a leading citation of a standard taken out,
/// and the decisions of RULES.md it cites taken out too. A message that
/// cites nothing is its own text.
fn cited(message: &str) -> (Option<String>, String) {
    let mut text = message.trim_start();
    while let Some(rest) = TAGS.iter().find_map(|t| text.strip_prefix(t)) {
        text = rest.trim_start();
    }
    let citation =
        text.strip_prefix('[').and_then(|rest| rest.split_once(']')).filter(|(rule, _)| STANDARDS.iter().any(|s| rule.starts_with(s)));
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
/// Always: the error is the result.
pub fn fail<T>(code: Code, msg: impl Into<String>) -> Result<T> {
    Err(SqlError::new(code, msg))
}

/// A new `SqlError` with the SQLSTATE `state`, as an `Err`.
///
/// # Errors
///
/// Always: the error is the result.
pub fn fail_with<T>(code: Code, state: SqlState, msg: impl Into<String>) -> Result<T> {
    Err(SqlError::new(code, msg).with_state(state))
}

// Unit tests: the SQLCODE of each code, as listed in CONFORMANCE.md (RULES.md R-TEST-1).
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

    /// Verifies: [DESIGN] RULES.md R-ERR-2: an error keeps the rule of a
    /// standard its source cites apart from its message, which says what
    /// happened in plain words; the source's tags for what no standard
    /// governs are dropped; a message citing nothing is its own text; the
    /// error shows its message, then its rule, then its position.
    #[test]
    fn errors_keep_their_rule_apart_from_their_message() {
        let e = SqlError::at(Code::SyntaxRule, 12, "[X3.135-1986 §5.7 SR3b] column ID is ambiguous; qualify it");
        assert_eq!((e.rule.as_deref(), e.msg.as_str()), (Some("X3.135-1986 §5.7 SR3b"), "column ID is ambiguous; qualify it"));
        assert_eq!(
            e.to_string(),
            "SQLCODE -103 (SQLSTATE 42000): column ID is ambiguous; qualify it [X3.135-1986 §5.7 SR3b] (at character 12)"
        );
        let tagged = SqlError::new(Code::Api, "[EXTENSION] [ISO/IEC 9075:1992 §21.1] only SELECT is granted");
        assert_eq!((tagged.rule.as_deref(), tagged.msg.as_str()), (Some("ISO/IEC 9075:1992 §21.1"), "only SELECT is granted"));
        let design = SqlError::new(Code::Api, "[DESIGN] no index T_X");
        assert_eq!((design.rule, design.msg.as_str()), (None, "no index T_X"));
        let plain = SqlError::new(Code::Io, "[see below] the disk is full");
        assert_eq!((plain.rule, plain.msg.as_str()), (None, "[see below] the disk is full"));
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
        assert_eq!(cited.rule.as_deref(), Some("ISO/IEC 9075-2:2023 §11.10"));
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
