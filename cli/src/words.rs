//! \[DESIGN\] The words of a statement as the client reads them for
//! itself (RULES.md D210, D219), its `<regular identifier>`s and key
//! words in upper case, outside literals, delimited identifiers and
//! comments [ISO/IEC 9075:1992 §5.2, §5.3], so it can tell an UPDATE
//! without WHERE, a statement that changes the schema, or the context a
//! word is completed in, without parsing it.

/// UPDATE, which SAFE_UPDATES refuses without WHERE.
pub const UPDATE: &str = "UPDATE";
/// DELETE, which SAFE_UPDATES refuses without WHERE.
pub const DELETE: &str = "DELETE";
/// WHERE.
pub const WHERE: &str = "WHERE";
/// The first words of statements that may change the names the schema
/// holds, or undo such a change, so tab completion reads them again after.
pub const SCHEMA_CHANGES: [&str; 5] = ["CREATE", "ALTER", "DROP", "ROLLBACK", "IMPORT"];
/// The first words of statements that end or mark a transaction, or
/// change the connection, so the prompt's session status is read again.
pub const TRANSACTION_CONTROL: [&str; 8] = ["COMMIT", "ROLLBACK", "SAVEPOINT", "RELEASE", "START", "SET", "CONNECT", "DISCONNECT"];

/// What is being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum In {
    Code,
    Quote,
    Ident,
    /// A `<simple comment>`, to the end of its line.
    Line,
    /// A `<bracketed comment>`, of this many levels nested [ISO/IEC
    /// 9075-2:2023 §5.2 SR11].
    Block(usize),
}

/// The words of `sql`, in upper case, outside its literals, delimited
/// identifiers and comments, each with where it begins.
pub fn words(sql: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut state = In::Code;
    let mut word: Option<(usize, String)> = None;
    let mut chars = sql.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let in_word = state == In::Code && (c.is_alphanumeric() || c == '_');
        if in_word {
            word.get_or_insert_with(|| (at, String::new())).1.extend(c.to_uppercase());
            continue;
        }
        found.extend(word.take());
        let (next, pair) = step(state, c, chars.peek().map(|(_, n)| *n));
        if pair {
            chars.next();
        }
        state = next;
    }
    found.extend(word);
    found
}

/// What is read after `c`, then `after` if there is more, in `state`, and
/// whether `c` and `after` are one pair, `--`, `/*` or `*/`, both taken.
fn step(state: In, c: char, after: Option<char>) -> (In, bool) {
    match (state, c, after) {
        (In::Code, '\'', _) => (In::Quote, false),
        (In::Code, '"', _) => (In::Ident, false),
        (In::Code, '-', Some('-')) => (In::Line, true),
        (In::Code, '/', Some('*')) => (In::Block(1), true),
        (In::Block(depth), '/', Some('*')) => (In::Block(depth.saturating_add(1)), true),
        (In::Block(depth), '*', Some('/')) => (if depth > 1 { In::Block(depth.saturating_sub(1)) } else { In::Code }, true),
        (In::Quote, '\'', _) | (In::Ident, '"', _) | (In::Line, '\n', _) => (In::Code, false),
        (In::Code | In::Quote | In::Ident | In::Line | In::Block(_), _, _) => (state, false),
    }
}

/// The first word of `sql`, in upper case, if it has one.
pub fn first(sql: &str) -> Option<String> {
    words(sql).into_iter().next().map(|(_, w)| w)
}

/// \[DESIGN\] Whether `sql` is an UPDATE or DELETE without WHERE, which
/// changes every row of its table (RULES.md D219).
pub fn unbounded_change(sql: &str) -> bool {
    let all = words(sql);
    let changes = all.first().is_some_and(|(_, w)| w == UPDATE || w == DELETE);
    changes && !all.iter().any(|(_, w)| w == WHERE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D219; [ISO/IEC 9075:1992 §5.2, §5.3]. A
    /// statement's words are read in upper case outside literals,
    /// delimited identifiers and comments.
    #[test]
    fn words_are_read_outside_quotes_and_comments() {
        let found: Vec<String> = words("select a_1, 'where' \"WHERE\" -- where\nfrom t").into_iter().map(|(_, w)| w).collect();
        assert_eq!(found, ["SELECT", "A_1", "FROM", "T"]);
        assert_eq!(words("x y")[1], (2, "Y".to_owned()));
        assert_eq!(first("  drop table t"), Some("DROP".to_owned()));
        assert_eq!(first("-- nothing"), None);
        assert_eq!(first("a-b"), Some("A".to_owned()));
    }

    /// Verifies: [DESIGN] RULES.md D219. UPDATE and DELETE without WHERE
    /// change every row. With WHERE, or another statement, they do not. A
    /// WHERE in a literal is none. MC/DC of `changes && !where` takes
    /// UPDATE without WHERE, UPDATE with it, and a SELECT without it.
    #[test]
    fn changes_of_every_row_are_found() {
        assert!(unbounded_change("UPDATE T SET A = 1"));
        assert!(unbounded_change("delete from t"));
        assert!(unbounded_change("DELETE FROM T -- WHERE A = 1"));
        assert!(!unbounded_change("UPDATE T SET A = 1 WHERE B = 2"));
        assert!(!unbounded_change("DELETE FROM T WHERE CURRENT OF C"));
        assert!(!unbounded_change("SELECT * FROM T"));
        assert!(unbounded_change("UPDATE T SET A = 'WHERE'"));
    }

    /// Verifies: [DESIGN] RULES.md D219 [ISO/IEC 9075-2:2023 §5.2 SR11,
    /// SR12]. A WHERE in a bracketed comment, nested or not, is no WHERE,
    /// and the words after the comment are read. Regression test
    /// (R-TEST-7). A bracketed comment was read as code, so a WHERE in one
    /// let an UPDATE of every row through SAFE_UPDATES.
    #[test]
    fn a_bracketed_comment_holds_no_words() {
        assert!(unbounded_change("UPDATE T SET A = 1 /* WHERE B = 2 */"));
        assert!(unbounded_change("DELETE /* a /* nested */ WHERE */ FROM T"));
        assert!(!unbounded_change("DELETE /* c */ FROM T WHERE A = 1"));
        let found: Vec<String> = words("a/*b*/c / d */ e").into_iter().map(|(_, w)| w).collect();
        assert_eq!(found, ["A", "C", "D", "E"]);
    }
}
