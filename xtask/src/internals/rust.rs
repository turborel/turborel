//! The text of one item of a Rust source file, as an `item` row of the
//! Internals volume's map seals it (RULES.md R-DOC-10).
//!
//! The source is read as tokens, so a brace inside a string, a character
//! or a comment never ends a body, and a lifetime is not taken for a
//! character. Comments, doc comments and attributes are dropped. The tokens
//! are written back with one space between two words, where the source must
//! have one, and none elsewhere, and a comma before a closing bracket is
//! dropped. So rewrapping, rewording a comment or changing an attribute
//! leaves the seal alone.
//!
//! For a trait the text is its header and the members its implementors must
//! write, those ending in a semicolon. Provided methods are left out, since
//! they are fast paths with correct defaults and the chapters say only that
//! they exist. For a struct, enum or union it is the whole declaration, and
//! for a const, static or type alias the declaration up to its semicolon.
//! `Name::method` is one method's signature, of the trait `Name` or of an
//! inherent `impl Name` block.

/// Why a source could not be read as tokens.
const UNTERMINATED: &str = "has a string, character or block comment that never ends";
/// The key words that start an item a target may name.
const ITEM_KEYWORDS: [&str; 7] = ["trait", "struct", "enum", "union", "const", "static", "type"];
/// The key words whose item ends with the group of its braces.
const BRACED_ITEMS: [&str; 3] = ["struct", "enum", "union"];
/// What separates a container from its method in a target.
const PATH_SEPARATOR: &str = "::";

/// One token of the source.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    text: String,
}

impl Token {
    fn is(&self, text: &str) -> bool {
        self.text == text
    }

    fn is_ident(&self) -> bool {
        self.text.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
    }

    /// Whether the token is a word, a number, a literal or a lifetime, which
    /// another such token beside it would run into.
    fn is_word(&self) -> bool {
        self.text.chars().next().is_some_and(|c| is_ident(c) || c == '\'' || c == '"')
    }
}

/// The normalized text of the item `target` names in `source`: `Name`, or
/// `Name::method`. `Ok(None)` if no such item is there.
pub fn item(source: &str, target: &str) -> Result<Option<String>, String> {
    let tokens = without_attributes(&tokens(source)?);
    Ok(match target.split_once(PATH_SEPARATOR) {
        Some((container, method)) => method_signature(&tokens, container, method),
        None => declaration(&tokens, target),
    })
}

/// Reads characters into tokens.
struct Scanner {
    chars: Vec<char>,
    at: usize,
}

impl Scanner {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at.saturating_add(ahead)).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek(0)?;
        self.at = self.at.saturating_add(1);
        Some(c)
    }

    /// Moves the characters `keep` accepts into `out`.
    fn take_while(&mut self, out: &mut String, keep: fn(char) -> bool) {
        while let Some(c) = self.peek(0).filter(|&c| keep(c)) {
            out.push(c);
            self.at = self.at.saturating_add(1);
        }
    }

    /// Whether a comment starts here.
    fn at_comment(&self) -> bool {
        self.peek(0) == Some('/') && matches!(self.peek(1), Some('/' | '*'))
    }

    /// Skips the comment that starts here.
    fn comment(&mut self) -> Result<(), String> {
        if self.peek(1) == Some('*') {
            return self.block_comment();
        }
        while self.peek(0).is_some_and(|c| c != '\n') {
            self.bump();
        }
        Ok(())
    }

    /// Skips a block comment, which may hold others.
    fn block_comment(&mut self) -> Result<(), String> {
        let mut depth = 0_usize;
        loop {
            let c = self.bump();
            match (c, self.peek(0)) {
                (Some('/'), Some('*')) => {
                    self.bump();
                    depth = depth.saturating_add(1);
                }
                (Some('*'), Some('/')) => {
                    self.bump();
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Ok(());
                    }
                }
                (Some(_), _) => {}
                (None, _) => return Err(UNTERMINATED.to_owned()),
            }
        }
    }

    /// The token that starts with `c`.
    fn token(&mut self, c: char) -> Result<String, String> {
        if c == '"' {
            self.string(String::new())
        } else if c == '\'' {
            self.quote(String::new())
        } else if is_ident(c) {
            self.word()
        } else {
            self.bump();
            Ok(c.to_string())
        }
    }

    /// A word, a number, or a literal a word prefixes: `r"…"`, `b"…"`, `b'…'`.
    fn word(&mut self) -> Result<String, String> {
        let mut text = String::new();
        self.take_while(&mut text, is_ident);
        if text.starts_with(|c: char| c.is_ascii_digit()) && self.peek(0) == Some('.') && self.peek(1).is_some_and(|c| c.is_ascii_digit()) {
            text.extend(self.bump());
            self.take_while(&mut text, is_ident);
        }
        match (text.as_str(), self.peek(0)) {
            ("r" | "br" | "cr", Some('"' | '#')) => self.raw_string(text),
            ("b" | "c", Some('"')) => self.string(text),
            ("b", Some('\'')) => self.quote(text),
            _ => Ok(text),
        }
    }

    /// A string literal after `text`, its prefix, escapes kept as written.
    fn string(&mut self, mut text: String) -> Result<String, String> {
        text.extend(self.bump());
        loop {
            let c = self.bump().ok_or(UNTERMINATED)?;
            text.push(c);
            if c == '\\' {
                text.push(self.bump().ok_or(UNTERMINATED)?);
            } else if c == '"' {
                return Ok(text);
            }
        }
    }

    /// A raw string after `text`, its prefix, or a raw identifier `r#name`.
    fn raw_string(&mut self, mut text: String) -> Result<String, String> {
        let mut hashes = 0_usize;
        while self.peek(hashes) == Some('#') {
            hashes = hashes.saturating_add(1);
        }
        if self.peek(hashes) != Some('"') {
            text.extend(self.bump());
            self.take_while(&mut text, is_ident);
            return Ok(text);
        }
        for _ in 0..=hashes {
            text.extend(self.bump());
        }
        loop {
            let c = self.bump().ok_or(UNTERMINATED)?;
            text.push(c);
            if c == '"' && (0..hashes).all(|k| self.peek(k) == Some('#')) {
                for _ in 0..hashes {
                    text.extend(self.bump());
                }
                return Ok(text);
            }
        }
    }

    /// A character literal after `text`, its prefix, or a lifetime.
    fn quote(&mut self, mut text: String) -> Result<String, String> {
        if self.peek(1) == Some('\\') || self.peek(2) == Some('\'') {
            text.extend(self.bump());
            loop {
                let c = self.bump().ok_or(UNTERMINATED)?;
                text.push(c);
                if c == '\\' {
                    text.push(self.bump().ok_or(UNTERMINATED)?);
                } else if c == '\'' {
                    return Ok(text);
                }
            }
        }
        text.extend(self.bump());
        self.take_while(&mut text, is_ident);
        Ok(text)
    }
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The tokens of `source`.
fn tokens(source: &str) -> Result<Vec<Token>, String> {
    let mut scanner = Scanner { chars: source.chars().collect(), at: 0 };
    let mut tokens = Vec::new();
    while let Some(c) = scanner.peek(0) {
        if c.is_whitespace() {
            scanner.bump();
        } else if scanner.at_comment() {
            scanner.comment()?;
        } else {
            tokens.push(Token { text: scanner.token(c)? });
        }
    }
    Ok(tokens)
}

/// Whether `token` opens a group, and so may hold a `;` or `{` of its own.
fn opens(token: &Token) -> bool {
    token.is("(") || token.is("[") || token.is("{")
}

fn closes(token: &Token) -> bool {
    token.is(")") || token.is("]") || token.is("}")
}

/// Where the group opened at `open` closes.
fn group_end(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (at, token) in tokens.iter().enumerate().skip(open) {
        if opens(token) {
            depth = depth.saturating_add(1);
        } else if closes(token) {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(at);
            }
        }
    }
    None
}

/// `tokens` without their attributes, `#[…]` and `#![…]`.
fn without_attributes(tokens: &[Token]) -> Vec<Token> {
    let mut kept = Vec::new();
    let mut at = 0_usize;
    while let Some(token) = tokens.get(at) {
        let open = if tokens.get(at.saturating_add(1)).is_some_and(|t| t.is("!")) { at.saturating_add(2) } else { at.saturating_add(1) };
        let end = if token.is("#") && tokens.get(open).is_some_and(|t| t.is("[")) { group_end(tokens, open) } else { None };
        if let Some(end) = end {
            at = end.saturating_add(1);
        } else {
            kept.push(token.clone());
            at = at.saturating_add(1);
        }
    }
    kept
}

/// The text of `tokens`: a space between two words alone, and no comma
/// before a closing bracket, which a vertical layout adds.
fn render(tokens: &[Token]) -> String {
    let mut text = String::new();
    let mut before: Option<&Token> = None;
    for (at, token) in tokens.iter().enumerate() {
        let next_closes = tokens.get(at.saturating_add(1)).is_some_and(closes);
        if token.is(",") && next_closes {
            continue;
        }
        if before.is_some_and(Token::is_word) && token.is_word() {
            text.push(' ');
        }
        text.push_str(&token.text);
        before = Some(token);
    }
    text
}

/// Where the item named `name` starts: its key word.
fn find_item(tokens: &[Token], name: &str) -> Option<usize> {
    let named = |at: usize| tokens.get(at.saturating_add(1)).is_some_and(|t| t.is(name));
    tokens.iter().enumerate().position(|(at, token)| ITEM_KEYWORDS.contains(&token.text.as_str()) && named(at))
}

/// The declaration of `name`: a trait's contract, or a whole item.
fn declaration(tokens: &[Token], name: &str) -> Option<String> {
    let start = find_item(tokens, name)?;
    let keyword = tokens.get(start)?;
    if keyword.is("trait") {
        return trait_contract(tokens, start);
    }
    let braced = BRACED_ITEMS.contains(&keyword.text.as_str());
    let mut at = start;
    while let Some(token) = tokens.get(at) {
        if token.is(";") || (braced && token.is("{")) {
            let end = if token.is("{") { group_end(tokens, at)? } else { at };
            return tokens.get(start..=end).map(render);
        }
        let last = if opens(token) { group_end(tokens, at)? } else { at };
        at = last.saturating_add(1);
    }
    None
}

/// The body of the block whose header starts at `start`: the tokens
/// between its braces, and where the header ends.
fn block(tokens: &[Token], start: usize) -> Option<(usize, &[Token])> {
    let open = start.saturating_add(tokens.get(start..)?.iter().position(|t| t.is("{"))?);
    let close = group_end(tokens, open)?;
    Some((open, tokens.get(open.saturating_add(1)..close)?))
}

/// The members of a block's body, each with whether it has a body of its own.
fn members(body: &[Token]) -> Vec<(&[Token], bool)> {
    let mut found = Vec::new();
    let (mut start, mut at) = (0_usize, 0_usize);
    while let Some(token) = body.get(at) {
        let end = if opens(token) { group_end(body, at) } else { Some(at) };
        let Some(end) = end else { break };
        let ends = token.is(";") || token.is("{");
        if let (true, Some(member)) = (ends, body.get(start..=end)) {
            found.push((member, token.is("{")));
            start = end.saturating_add(1);
        }
        at = end.saturating_add(1);
    }
    found
}

/// A trait's header and the members its implementors must write.
fn trait_contract(tokens: &[Token], start: usize) -> Option<String> {
    let (open, body) = block(tokens, start)?;
    let mut parts = vec![render(tokens.get(start..open)?)];
    parts.extend(members(body).into_iter().filter(|(_, provided)| !provided).map(|(member, _)| render(member)));
    Some(parts.join(" "))
}

/// The name of the type an inherent `impl` block at `start` is for, or
/// `None` for an `impl` of a trait.
fn impl_self(tokens: &[Token], start: usize) -> Option<&str> {
    let mut at = start.saturating_add(1);
    if tokens.get(at).is_some_and(|t| t.is("<")) {
        at = angle_end(tokens, at)?.saturating_add(1);
    }
    let header = tokens.get(at..)?;
    let end = header.iter().position(|t| t.is("{"))?;
    if header.get(..end)?.iter().any(|t| t.is("for")) {
        return None;
    }
    header.iter().take_while(|t| t.is_ident() || t.is(":")).filter(|t| t.is_ident()).last().map(|t| t.text.as_str())
}

/// Where the generic parameters opened at `open` close. A `>` after `-` is
/// an arrow, not a close.
fn angle_end(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    let mut arrow = false;
    for (at, token) in tokens.iter().enumerate().skip(open) {
        if token.is("<") {
            depth = depth.saturating_add(1);
        } else if token.is(">") && !arrow {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(at);
            }
        }
        arrow = token.is("-");
    }
    None
}

/// The signature of `method` in the trait `container` or an inherent
/// `impl container` block: the member up to its body or semicolon.
fn method_signature(tokens: &[Token], container: &str, method: &str) -> Option<String> {
    let owns = |at: usize, token: &Token| {
        let trait_named = token.is("trait") && tokens.get(at.saturating_add(1)).is_some_and(|t| t.is(container));
        trait_named || (token.is("impl") && impl_self(tokens, at) == Some(container))
    };
    for (at, token) in tokens.iter().enumerate() {
        if !owns(at, token) {
            continue;
        }
        let (_, body) = block(tokens, at)?;
        for (member, provided) in members(body) {
            let named = member.windows(2).any(|pair| pair.first().is_some_and(|t| t.is("fn")) && pair.get(1).is_some_and(|t| t.is(method)));
            let signature = if provided { member.iter().position(|t| t.is("{")) } else { member.len().checked_sub(1) };
            if let (true, Some(end)) = (named, signature) {
                return member.get(..end).map(render);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r##"
//! A module.
use std::fmt;

/// A trait. A brace in a doc comment: {
#[expect(clippy::x, reason = "y")]
pub trait Store<'a>: Send where Self: Sized {
    /// Required.
    fn commit(&mut self, rows: &[u8; 4]) -> Result<(), E>;
    type Rows;
    /// Provided, a fast path.
    fn fast(&self) -> usize {
        let s = "}"; let c = '}'; let r = r#"}"#;
        0
    }
}

pub struct Pair { a: u8, /* the second */ b: Vec<&'static str> }
pub struct Unit;
pub const LIMIT: [u8; 2] = [1, 2];

impl<F: Fn() -> u8> Pair {
    pub fn new(a: u8) -> Self { Pair { a, b: Vec::new() } }
}
impl fmt::Display for Pair {
    fn new(&self) {}
}
"##;

    /// Verifies: [TOOL] R-DOC-10 a trait is sealed by its header and its
    /// required members alone. Comments, attributes and a provided method,
    /// with braces in its strings, characters and raw strings, are left out,
    /// and rewrapping a signature with a trailing comma changes nothing.
    #[test]
    fn a_trait_is_its_required_members() {
        let text = item(SOURCE, "Store").unwrap().unwrap();
        assert_eq!(text, "trait Store<'a>:Send where Self:Sized fn commit(&mut self,rows:&[u8;4])->Result<(),E>; type Rows;");
        let vertical = "fn commit(\n        &mut self, // the store\n        rows: &[u8; 4],\n    )";
        let rewrapped =
            SOURCE.replace("fn commit(&mut self, rows: &[u8; 4])", vertical).replace("#[expect(clippy::x, reason = \"y\")]", "#[must_use]");
        assert_eq!(item(&rewrapped, "Store").unwrap().unwrap(), text);
        let added = SOURCE.replace("/// Provided, a fast path.", "fn other(&self) -> u8 { 1 }");
        assert_eq!(item(&added, "Store").unwrap().unwrap(), text, "a provided method changes no seal");
        let changed = SOURCE.replace("type Rows;", "type Rows; fn begin(&self);");
        assert_ne!(item(&changed, "Store").unwrap().unwrap(), text, "a required method changes the seal");
    }

    /// Verifies: [TOOL] R-DOC-10 a struct is its whole declaration without
    /// comments, a unit struct and a const end at their semicolon, a method
    /// is its signature in a trait or an inherent `impl` (generics with an
    /// arrow among them), never a trait `impl`'s, and a name not declared is
    /// not found.
    #[test]
    fn structs_consts_and_methods_are_found() {
        assert_eq!(item(SOURCE, "Pair").unwrap().unwrap(), "struct Pair{a:u8,b:Vec<&'static str>}");
        assert_eq!(item(SOURCE, "Unit").unwrap().unwrap(), "struct Unit;");
        assert_eq!(item(SOURCE, "LIMIT").unwrap().unwrap(), "const LIMIT:[u8;2]=[1,2];");
        assert_eq!(item(SOURCE, "Store::commit").unwrap().unwrap(), "fn commit(&mut self,rows:&[u8;4])->Result<(),E>");
        assert_eq!(item(SOURCE, "Store::fast").unwrap().unwrap(), "fn fast(&self)->usize");
        assert_eq!(item(SOURCE, "Pair::new").unwrap().unwrap(), "pub fn new(a:u8)->Self");
        assert_eq!(item(SOURCE, "Missing").unwrap(), None);
        assert_eq!(item(SOURCE, "Store::missing").unwrap(), None);
        assert_eq!(item(SOURCE, "fmt").unwrap(), None, "an import is no item");
    }

    /// Verifies: [TOOL] R-DOC-10 a source with a string or block comment that
    /// never ends cannot be read, rather than be sealed as far as it goes.
    #[test]
    fn an_unterminated_source_is_refused() {
        assert!(item("const A: &str = \"open;", "A").is_err());
        assert!(item("/* open /* nested */ const A: u8 = 1;", "A").is_err());
        assert_eq!(item("/* a /* b */ c */ const A: u8 = 1;", "A").unwrap().unwrap(), "const A:u8=1;");
    }
}
