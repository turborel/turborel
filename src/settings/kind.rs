//! What values a setting takes (`Kind`), and how they are told.

use crate::value::Value;
use crate::value::datetime::displacement_range;

/// What values a setting takes. A value is given as a `Value`. A whole
/// number is an exact number of scale 0, or of a scale whose digits are 0.
/// A number is of either kind, and a word or a name a character string.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A whole number from `min` to `max`.
    Integer {
        /// The least.
        min: i128,
        /// The greatest.
        max: i128,
    },
    /// A finite number from `min` to `max`.
    Number {
        /// The least.
        min: f64,
        /// The greatest.
        max: f64,
    },
    /// One of these words, upper case, whatever case it is given in.
    Choice(&'static [&'static str]),
    /// Some of these words, by commas, in the order given, at least one
    /// and none twice, each upper case whatever case it is given in
    /// (RULES.md D2757).
    Words(&'static [&'static str]),
    /// \[DESIGN\] One of these words, upper case whatever case it is given
    /// in, or a whole number from `min` to `max`, given as a number or in
    /// decimal digits (RULES.md D3708).
    WordOrInteger {
        /// The words.
        words: &'static [&'static str],
        /// The least number.
        min: i128,
        /// The greatest number.
        max: i128,
    },
    /// The name of a registered storage engine.
    Engine,
    /// The name of a registered index method.
    IndexMethod,
    /// The name of a registered hash function (`Database::register_hash_function`).
    HashFunction,
    /// The names of registered encodings, by commas, in the order data
    /// passes through them, empty for none (`Database::register_encoding`).
    Encodings,
    /// An `<identifier>`'s body, of at most `MAX_IDENTIFIER_LENGTH`
    /// characters, not empty, as given, its ends trimmed.
    Identifier,
    /// A time zone displacement, ±HH:MM, from -12:59 to +14:00 [ISO/IEC
    /// 9075-2:2023 §4.7.2] (`value/datetime.rs`).
    Displacement,
    /// Text of at most `max` characters, as given, its ends trimmed. It may
    /// be empty.
    Text {
        /// The most characters.
        max: usize,
    },
    /// \[EXTENSION\] Of a table option only. Names of the table's columns,
    /// by commas, at most `most` of them, none twice, empty for none. A
    /// column named is not dropped (`db/alter/columns.rs`).
    Columns {
        /// The most columns.
        most: usize,
    },
}

impl Kind {
    /// The values it takes, in words, as INFORMATION_SCHEMA.SETTINGS shows
    /// them and a value refused is told.
    pub fn described(&self) -> String {
        match self {
            Kind::Integer { min, max } => format!("INTEGER FROM {min} TO {max}"),
            Kind::Number { min, max } => format!("NUMBER FROM {} TO {}", Value::Approx(*min), Value::Approx(*max)),
            Kind::Choice(words) => format!("ONE OF {}", words.join(", ")),
            Kind::Words(words) => format!("SOME OF {}, BY COMMAS", words.join(", ")),
            Kind::WordOrInteger { words, min, max } => format!("ONE OF {}, OR AN INTEGER FROM {min} TO {max}", words.join(", ")),
            Kind::Engine => "A STORAGE ENGINE".to_owned(),
            Kind::IndexMethod => "AN INDEX METHOD".to_owned(),
            Kind::HashFunction => "A HASH FUNCTION".to_owned(),
            Kind::Encodings => "ENCODINGS, BY COMMAS".to_owned(),
            Kind::Identifier => "AN IDENTIFIER".to_owned(),
            Kind::Displacement => format!("A TIME ZONE DISPLACEMENT {}", displacement_range().to_uppercase()),
            Kind::Text { max } => format!("TEXT OF AT MOST {max} CHARACTERS"),
            Kind::Columns { most } => format!("AT MOST {most} OF THE TABLE'S COLUMNS, BY COMMAS"),
        }
    }
}

/// `value` as a value of `Kind::Integer` from `min` to `max`, if it is an
/// exact number of no fraction in that range.
pub(crate) fn integer(value: &Value, (min, max): (i128, i128)) -> Option<Value> {
    let Value::Exact(d) = value else { return None };
    let unit = crate::value::pow10(d.scale)?;
    let n = d.units.checked_div(unit).filter(|n| n.checked_mul(unit) == Some(d.units))?;
    (min..=max).contains(&n).then(|| super::builtin::whole(n))
}

/// `text` as a value of `Kind::Words`, of `words`, each upper case and
/// joined by commas, or none if it names none, a word not of `words`, or
/// one twice (RULES.md D2757).
pub(crate) fn some_of(text: &str, words: &[&str]) -> Option<String> {
    let mut taken: Vec<String> = Vec::new();
    for word in text.split(',').map(|w| w.trim().to_ascii_uppercase()) {
        if !words.contains(&word.as_str()) || taken.contains(&word) {
            return None;
        }
        taken.push(word);
    }
    Some(taken.join(","))
}

/// \[EXTENSION\] The column names of `text`, a value of `Kind::Columns`,
/// by commas, or none if it is malformed. Each is an `<identifier>` as SQL
/// reads one. A regular one is upper case. A delimited one, in double
/// quotes, is as written, a quote in it doubled [ISO/IEC 9075:1992 §5.2
/// SR10, SR13, SR14].
pub fn column_names(text: &str) -> Option<Vec<String>> {
    let mut names = Vec::new();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        // At the end, only if no comma came before.
        if chars.peek().is_none() {
            return names.is_empty().then_some(names);
        }
        let mut name = String::new();
        if chars.next_if_eq(&'"').is_some() {
            loop {
                let c = chars.next()?;
                if c != '"' {
                    name.push(c);
                } else if chars.next_if_eq(&'"').is_some() {
                    name.push('"');
                } else {
                    break;
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| *c != ',') {
                name.push(c);
            }
            name = name.trim().to_uppercase();
        }
        if name.is_empty() {
            return None;
        }
        names.push(name);
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        match chars.next() {
            None => return Some(names),
            Some(',') => {}
            Some(_) => return None,
        }
    }
}

/// \[EXTENSION\] `names` as a value of `Kind::Columns`, by commas. Each
/// regular one is as it is, and each other delimited.
pub fn column_list(names: &[String]) -> String {
    let written: Vec<String> = names
        .iter()
        .map(|n| {
            let regular = n.chars().next().is_some_and(char::is_alphabetic)
                && n.chars().all(|c| c.is_alphanumeric() || c == '_')
                && *n == n.to_uppercase();
            if regular { n.clone() } else { format!("\"{}\"", n.replace('"', "\"\"")) }
        })
        .collect();
    written.join(", ")
}
